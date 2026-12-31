//! SQL queries for Goal mode (`goal_runs`, `goal_iterations`, `goal_proposals`,
//! `goal_chat_settings`).
//!
//! All state transitions for Goal runs live here so callers never issue ad-hoc
//! status updates across crates.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, Result};
use uuid::Uuid;

use super::models::{GoalIteration, GoalProposal, GoalRun};

pub const GOAL_STATUS_RUNNING_WORKER: &str = "running_worker";
pub const GOAL_STATUS_VERIFYING: &str = "verifying";
pub const GOAL_STATUS_COUNTDOWN_NEXT: &str = "countdown_next";
pub const GOAL_STATUS_PAUSED_NEEDS_YOU: &str = "paused_needs_you";
pub const GOAL_STATUS_PAUSED_USER: &str = "paused_user";
pub const GOAL_STATUS_DONE: &str = "done";
pub const GOAL_STATUS_STOPPED: &str = "stopped";

pub const GOAL_VERDICT_PENDING: &str = "pending";
pub const GOAL_VERDICT_MET: &str = "met";
pub const GOAL_VERDICT_NOT_DONE: &str = "not_done";
pub const GOAL_VERDICT_BLOCKED: &str = "blocked";

pub const GOAL_PROPOSAL_MODE_SUGGESTION: &str = "suggestion";
pub const GOAL_PROPOSAL_MODE_CONTRACT: &str = "contract";

pub const GOAL_PROPOSAL_STATUS_PENDING: &str = "pending";
pub const GOAL_PROPOSAL_STATUS_ACCEPTED: &str = "accepted";
pub const GOAL_PROPOSAL_STATUS_DISMISSED: &str = "dismissed";

#[derive(Debug, Clone)]
pub struct CreateGoalRunParams<'a> {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub status: &'a str,
    pub title: &'a str,
    pub original_prompt: &'a str,
    pub worker_persona_id: Option<Uuid>,
    pub verifier_persona_id: Option<Uuid>,
    pub verifier_harness: &'a str,
    pub verifier_model: &'a str,
    pub verifier_effort: &'a str,
    pub criteria_json: &'a Value,
    pub protected_paths: &'a [String],
    pub max_iterations: i32,
    pub max_tokens: i64,
    pub max_spend_usd: f64,
    pub max_wall_clock_sec: i32,
    pub stall_threshold: i32,
    pub auto_continue_sec: i32,
    pub start_commit_sha: &'a str,
    pub shape: GoalRunShape<'a>,
}

/// What kind of goal this is: where it lives, whether it ends, how its budget
/// resets, and the worker it runs on. The default is a bounded chat goal on
/// the chat's own harness, i.e. Goal mode as it was before standing goals.
#[derive(Debug, Clone)]
pub struct GoalRunShape<'a> {
    pub surface: &'a str,
    pub lifetime: &'a str,
    pub budget_period: &'a str,
    pub notify_policy_json: Value,
    pub worker_harness: &'a str,
    pub worker_model: &'a str,
    pub worker_speed: &'a str,
    pub source: &'a str,
    pub parent_stream_chat_id: Option<Uuid>,
}

impl Default for GoalRunShape<'_> {
    fn default() -> Self {
        Self {
            surface: "chat",
            lifetime: "bounded",
            budget_period: "total",
            notify_policy_json: Value::Object(serde_json::Map::new()),
            worker_harness: "",
            worker_model: "",
            worker_speed: "standard",
            source: "chat",
            parent_stream_chat_id: None,
        }
    }
}

pub async fn create_goal_run<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateGoalRunParams<'_>,
) -> Result<GoalRun> {
    sqlx::query_as(
        "INSERT INTO goal_runs (
            workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, max_iterations, max_tokens,
            max_spend_usd, max_wall_clock_sec, stall_threshold, auto_continue_sec,
            start_commit_sha, started_at, surface, lifetime, budget_period,
            notify_policy_json, worker_harness, worker_model, worker_speed, source,
            parent_stream_chat_id
         ) VALUES (
            $1, $2, $3, $4, $5,
            $6, $7, $8, $9,
            $10, $11, $12, $13, $14,
            $15, $16, $17, $18,
            $19, CASE WHEN $3 = 'running_worker' THEN now() ELSE NULL END,
            $20, $21, $22, $23, $24, $25, $26, $27, $28
         ) RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(arg.workspace_id)
    .bind(arg.chat_id)
    .bind(arg.status)
    .bind(arg.title)
    .bind(arg.original_prompt)
    .bind(arg.worker_persona_id)
    .bind(arg.verifier_persona_id)
    .bind(arg.verifier_harness)
    .bind(arg.verifier_model)
    .bind(arg.verifier_effort)
    .bind(arg.criteria_json)
    .bind(arg.protected_paths)
    .bind(arg.max_iterations)
    .bind(arg.max_tokens)
    .bind(arg.max_spend_usd)
    .bind(arg.max_wall_clock_sec)
    .bind(arg.stall_threshold)
    .bind(arg.auto_continue_sec)
    .bind(arg.start_commit_sha)
    .bind(arg.shape.surface)
    .bind(arg.shape.lifetime)
    .bind(arg.shape.budget_period)
    .bind(&arg.shape.notify_policy_json)
    .bind(arg.shape.worker_harness)
    .bind(arg.shape.worker_model)
    .bind(arg.shape.worker_speed)
    .bind(arg.shape.source)
    .bind(arg.shape.parent_stream_chat_id)
    .fetch_one(db)
    .await
}

pub async fn get_goal_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> Result<Option<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

pub async fn lock_goal_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> Result<Option<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

pub async fn get_active_goal_run_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> Result<Option<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs
         WHERE chat_id = $1
           AND status IN ('running_worker', 'verifying', 'countdown_next', 'waiting_wake', 'paused_needs_you', 'paused_user')
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

pub async fn get_latest_goal_run_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> Result<Option<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs
         WHERE chat_id = $1
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

pub async fn list_due_countdown_goal_runs<'e>(
    db: impl PgExecutor<'e>,
    limit: i64,
) -> Result<Vec<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs
         WHERE status = 'countdown_next'
           AND countdown_until IS NOT NULL
           AND countdown_until <= now()
         ORDER BY countdown_until ASC
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

pub async fn list_active_goal_chat_ids<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT DISTINCT chat_id FROM goal_runs
         WHERE workspace_id = $1
           AND status IN ('running_worker', 'verifying', 'countdown_next', 'waiting_wake', 'paused_needs_you', 'paused_user')",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

pub async fn start_goal_iteration_on_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    next_iteration: i32,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET status = 'running_worker',
             current_iteration = $2,
             countdown_until = NULL,
             pause_reason = '',
             pause_summary = '',
             pause_options_json = '[]'::jsonb,
             pending_steer_note = '',
             verifier_retry_count = 0,
             started_at = COALESCE(started_at, now()),
             last_wake_at = now(),
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(next_iteration)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct WorkerTurnSettledParams<'a> {
    pub id: Uuid,
    pub next_status: &'a str,
    pub add_worker_tokens: i64,
    pub add_worker_spend_usd: f64,
    pub elapsed_wall_sec: i32,
    pub pause_reason: &'a str,
    pub pause_summary: &'a str,
    pub pause_options_json: &'a Value,
}

pub async fn record_worker_turn_settled<'e>(
    db: impl PgExecutor<'e>,
    arg: &WorkerTurnSettledParams<'_>,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET status = $2,
             tokens_used_worker = tokens_used_worker + $3,
             spend_usd_worker = spend_usd_worker + $4,
             period_spend_usd = period_spend_usd + $4,
             elapsed_wall_sec = GREATEST(elapsed_wall_sec, $5),
             pause_reason = $6,
             pause_summary = $7,
             pause_options_json = $8,
             countdown_until = NULL,
             verifier_retry_count = 0,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(arg.id)
    .bind(arg.next_status)
    .bind(arg.add_worker_tokens)
    .bind(arg.add_worker_spend_usd)
    .bind(arg.elapsed_wall_sec)
    .bind(arg.pause_reason)
    .bind(arg.pause_summary)
    .bind(arg.pause_options_json)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct VerdictAppliedParams<'a> {
    pub id: Uuid,
    pub next_status: &'a str,
    pub criteria_json: &'a Value,
    pub consecutive_no_progress: i32,
    pub last_brief_hash: &'a str,
    pub add_verifier_tokens: i64,
    pub add_verifier_spend_usd: f64,
    pub elapsed_wall_sec: i32,
    pub pause_reason: &'a str,
    pub pause_summary: &'a str,
    pub pause_options_json: &'a Value,
    pub countdown_until: Option<DateTime<Utc>>,
    /// 1 when a standing goal's wake ended `quiet` (the held-back counter).
    pub add_quiet_wakes: i32,
}

pub async fn record_verdict_applied<'e>(
    db: impl PgExecutor<'e>,
    arg: &VerdictAppliedParams<'_>,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET status = $2,
             criteria_json = $3,
             consecutive_no_progress = $4,
             last_brief_hash = $5,
             tokens_used_verifier = tokens_used_verifier + $6,
             spend_usd_verifier = spend_usd_verifier + $7,
             period_spend_usd = period_spend_usd + $7,
             quiet_wakes = quiet_wakes + $13,
             elapsed_wall_sec = GREATEST(elapsed_wall_sec, $8),
             pause_reason = $9,
             pause_summary = $10,
             pause_options_json = $11,
             countdown_until = $12,
             verifier_retry_count = 0,
             completed_at = CASE WHEN $2 IN ('done', 'stopped') THEN now() ELSE completed_at END,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(arg.id)
    .bind(arg.next_status)
    .bind(arg.criteria_json)
    .bind(arg.consecutive_no_progress)
    .bind(arg.last_brief_hash)
    .bind(arg.add_verifier_tokens)
    .bind(arg.add_verifier_spend_usd)
    .bind(arg.elapsed_wall_sec)
    .bind(arg.pause_reason)
    .bind(arg.pause_summary)
    .bind(arg.pause_options_json)
    .bind(arg.countdown_until)
    .bind(arg.add_quiet_wakes)
    .fetch_one(db)
    .await
}

pub async fn increment_verifier_retry<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    add_verifier_tokens: i64,
    add_verifier_spend_usd: f64,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET verifier_retry_count = verifier_retry_count + 1,
             tokens_used_verifier = tokens_used_verifier + $2,
             spend_usd_verifier = spend_usd_verifier + $3,
             period_spend_usd = period_spend_usd + $3,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(add_verifier_tokens)
    .bind(add_verifier_spend_usd)
    .fetch_one(db)
    .await
}

pub async fn transition_goal_run_status<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    status: &str,
    pause_reason: &str,
    pause_summary: &str,
    pause_options_json: &Value,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET status = $2,
             pause_reason = $3,
             pause_summary = $4,
             pause_options_json = $5,
             countdown_until = NULL,
             completed_at = CASE WHEN $2 IN ('done', 'stopped') THEN now() ELSE completed_at END,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(status)
    .bind(pause_reason)
    .bind(pause_summary)
    .bind(pause_options_json)
    .fetch_one(db)
    .await
}

pub async fn set_goal_steer_note<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    steer_note: &str,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET pending_steer_note = CASE
                WHEN pending_steer_note = '' THEN $2
                ELSE pending_steer_note || E'\\n' || $2
             END,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(steer_note)
    .fetch_one(db)
    .await
}

pub async fn append_approved_protected_exception<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    path: &str,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET approved_protected_exceptions = CASE
                WHEN $2 = ANY(approved_protected_exceptions) THEN approved_protected_exceptions
                ELSE array_append(approved_protected_exceptions, $2)
             END,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(path)
    .fetch_one(db)
    .await
}

pub async fn extend_goal_budget<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    add_iterations: i32,
    add_tokens: i64,
    add_spend_usd: f64,
    add_wall_clock_sec: i32,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET max_iterations = LEAST(100, max_iterations + $2),
             max_tokens = max_tokens + $3,
             max_spend_usd = max_spend_usd + $4,
             max_wall_clock_sec = max_wall_clock_sec + $5,
             consecutive_no_progress = 0,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(add_iterations)
    .bind(add_tokens)
    .bind(add_spend_usd)
    .bind(add_wall_clock_sec)
    .fetch_one(db)
    .await
}

pub async fn update_goal_criteria<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    criteria_json: &Value,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET criteria_json = $2,
             consecutive_no_progress = 0,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(criteria_json)
    .fetch_one(db)
    .await
}

pub async fn create_goal_iteration<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
    iteration_num: i32,
    worker_turn_id: Option<Uuid>,
    brief_in: &str,
    criteria_total_count: i32,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "INSERT INTO goal_iterations (
            goal_run_id, iteration_num, worker_turn_id, brief_in, criteria_total_count
         ) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (goal_run_id, iteration_num) DO UPDATE
         SET worker_turn_id = EXCLUDED.worker_turn_id,
             brief_in = EXCLUDED.brief_in,
             criteria_total_count = EXCLUDED.criteria_total_count,
             verdict_status = 'pending',
             verdict = '',
             wake_source = '',
             wake_events_json = '[]'::jsonb,
             rewound_at = NULL,
             completed_at = NULL
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(goal_run_id)
    .bind(iteration_num)
    .bind(worker_turn_id)
    .bind(brief_in)
    .bind(criteria_total_count)
    .fetch_one(db)
    .await
}

pub async fn get_goal_iteration<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
    iteration_num: i32,
) -> Result<Option<GoalIteration>> {
    sqlx::query_as(
        "SELECT id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant
         FROM goal_iterations
         WHERE goal_run_id = $1 AND iteration_num = $2",
    )
    .bind(goal_run_id)
    .bind(iteration_num)
    .fetch_optional(db)
    .await
}

pub async fn get_latest_goal_iteration<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
) -> Result<Option<GoalIteration>> {
    sqlx::query_as(
        "SELECT id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant
         FROM goal_iterations
         WHERE goal_run_id = $1 AND rewound_at IS NULL
         ORDER BY iteration_num DESC LIMIT 1",
    )
    .bind(goal_run_id)
    .fetch_optional(db)
    .await
}

pub async fn list_goal_iterations<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
) -> Result<Vec<GoalIteration>> {
    sqlx::query_as(
        "SELECT id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant
         FROM goal_iterations
         WHERE goal_run_id = $1
         ORDER BY iteration_num ASC",
    )
    .bind(goal_run_id)
    .fetch_all(db)
    .await
}

pub async fn update_goal_iteration_progress<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    progress_json: &Value,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET progress_json = $2
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(id)
    .bind(progress_json)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct IterationWorkerDoneParams<'a> {
    pub id: Uuid,
    pub checkpoint_sha: &'a str,
    pub checkpoint_id: Option<Uuid>,
    pub files_changed_count: i32,
    pub integrity_flags_json: &'a Value,
    pub worker_tokens: i64,
    pub worker_cost_usd: f64,
    pub duration_sec: i32,
}

pub async fn update_goal_iteration_worker_done<'e>(
    db: impl PgExecutor<'e>,
    arg: &IterationWorkerDoneParams<'_>,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET checkpoint_sha = $2,
             checkpoint_id = $3,
             files_changed_count = $4,
             integrity_flags_json = $5,
             worker_tokens = $6,
             worker_cost_usd = $7,
             duration_sec = $8
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(arg.id)
    .bind(arg.checkpoint_sha)
    .bind(arg.checkpoint_id)
    .bind(arg.files_changed_count)
    .bind(arg.integrity_flags_json)
    .bind(arg.worker_tokens)
    .bind(arg.worker_cost_usd)
    .bind(arg.duration_sec)
    .fetch_one(db)
    .await
}

pub async fn set_goal_iteration_verifier_turn<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    verifier_turn_id: Uuid,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET verifier_turn_id = $2
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(id)
    .bind(verifier_turn_id)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct IterationVerdictParams<'a> {
    pub id: Uuid,
    pub criteria_met_count: i32,
    pub criteria_total_count: i32,
    pub verdict_status: &'a str,
    pub verdict_json: &'a Value,
    pub next_brief: &'a str,
    pub brief_hash: &'a str,
    pub verifier_tokens: i64,
    pub verifier_cost_usd: f64,
    /// A standing goal's wake verdict; empty for bounded goals.
    pub verdict: &'a str,
}

pub async fn update_goal_iteration_verdict<'e>(
    db: impl PgExecutor<'e>,
    arg: &IterationVerdictParams<'_>,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET criteria_met_count = $2,
             criteria_total_count = $3,
             verdict_status = $4,
             verdict_json = $5,
             next_brief = $6,
             brief_hash = $7,
             verifier_tokens = verifier_tokens + $8,
             verifier_cost_usd = verifier_cost_usd + $9,
             verdict = $10,
             completed_at = now()
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(arg.id)
    .bind(arg.criteria_met_count)
    .bind(arg.criteria_total_count)
    .bind(arg.verdict_status)
    .bind(arg.verdict_json)
    .bind(arg.next_brief)
    .bind(arg.brief_hash)
    .bind(arg.verifier_tokens)
    .bind(arg.verifier_cost_usd)
    .bind(arg.verdict)
    .fetch_one(db)
    .await
}

pub async fn update_goal_iteration_next_brief<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    next_brief: &str,
    brief_hash: &str,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET next_brief = $2,
             brief_hash = $3
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(id)
    .bind(next_brief)
    .bind(brief_hash)
    .fetch_one(db)
    .await
}

pub async fn rewind_goal_iterations_after<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
    keep_iteration_num: i32,
) -> Result<u64> {
    let res = sqlx::query(
        "UPDATE goal_iterations
         SET rewound_at = now()
         WHERE goal_run_id = $1 AND iteration_num > $2 AND rewound_at IS NULL",
    )
    .bind(goal_run_id)
    .bind(keep_iteration_num)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

pub async fn set_goal_run_current_iteration<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    iteration_num: i32,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET current_iteration = $2,
             consecutive_no_progress = 0,
             status = 'paused_user',
             pause_reason = 'rewound',
             pause_summary = 'Rewound to checkpoint after iteration ' || $2::text,
             pause_options_json = '[]'::jsonb,
             countdown_until = NULL,
             updated_at = now()
         WHERE id = $1
         RETURNING id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id",
    )
    .bind(id)
    .bind(iteration_num)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct CreateGoalProposalParams<'a> {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub turn_id: Option<Uuid>,
    pub proposed_by_persona_id: Option<Uuid>,
    pub mode: &'a str,
    pub rationale_bullets_json: &'a Value,
    pub estimate_json: &'a Value,
    pub draft_contract_json: &'a Value,
}

pub async fn create_goal_proposal<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateGoalProposalParams<'_>,
) -> Result<GoalProposal> {
    sqlx::query_as(
        "INSERT INTO goal_proposals (
            workspace_id, chat_id, turn_id, proposed_by_persona_id, mode,
            rationale_bullets_json, estimate_json, draft_contract_json
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, workspace_id, chat_id, turn_id, proposed_by_persona_id, mode,
            rationale_bullets_json, estimate_json, draft_contract_json, status, created_at,
            decided_at",
    )
    .bind(arg.workspace_id)
    .bind(arg.chat_id)
    .bind(arg.turn_id)
    .bind(arg.proposed_by_persona_id)
    .bind(arg.mode)
    .bind(arg.rationale_bullets_json)
    .bind(arg.estimate_json)
    .bind(arg.draft_contract_json)
    .fetch_one(db)
    .await
}

pub async fn get_goal_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> Result<Option<GoalProposal>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, turn_id, proposed_by_persona_id, mode,
            rationale_bullets_json, estimate_json, draft_contract_json, status, created_at,
            decided_at
         FROM goal_proposals
         WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

pub async fn list_goal_proposals_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    limit: i64,
) -> Result<Vec<GoalProposal>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, turn_id, proposed_by_persona_id, mode,
            rationale_bullets_json, estimate_json, draft_contract_json, status, created_at,
            decided_at
         FROM goal_proposals
         WHERE chat_id = $1
         ORDER BY created_at DESC
         LIMIT $2",
    )
    .bind(chat_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

pub async fn decide_goal_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    status: &str,
) -> Result<Option<GoalProposal>> {
    sqlx::query_as(
        "UPDATE goal_proposals
         SET status = $3,
             decided_at = now()
         WHERE id = $1 AND workspace_id = $2 AND status = 'pending'
         RETURNING id, workspace_id, chat_id, turn_id, proposed_by_persona_id, mode,
            rationale_bullets_json, estimate_json, draft_contract_json, status, created_at,
            decided_at",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(status)
    .fetch_optional(db)
    .await
}

/// Keep the reviewed text in history, but never revive a release decision
/// from an earlier grant. Bounded proposals in the same chats stay pending.
pub async fn supersede_wisp_proposals<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE goal_proposals p SET status='superseded', decided_at=now()
         FROM chat_sessions c
         WHERE p.chat_id=c.id AND c.workspace_id=$1 AND c.created_by=$2
           AND p.status='pending' AND (p.draft_contract_json->>'lifetime'='standing' OR p.draft_contract_json->>'surface'='wisp')",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn supersede_pending_goal_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> Result<u64> {
    let res = sqlx::query(
        "UPDATE goal_proposals
         SET status = 'superseded',
             decided_at = now()
         WHERE chat_id = $1 AND status = 'pending'",
    )
    .bind(chat_id)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

pub async fn get_goal_chat_suppress_suggestions<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> Result<bool> {
    let suppressed: Option<bool> = sqlx::query_scalar(
        "SELECT suppress_goal_suggestions FROM goal_chat_settings WHERE chat_id = $1",
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await?;
    Ok(suppressed.unwrap_or(false))
}

pub async fn set_goal_chat_suppress_suggestions<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    suppress: bool,
) -> Result<bool> {
    sqlx::query_scalar(
        "INSERT INTO goal_chat_settings (chat_id, suppress_goal_suggestions, updated_at)
         VALUES ($1, $2, now())
         ON CONFLICT (chat_id) DO UPDATE
         SET suppress_goal_suggestions = EXCLUDED.suppress_goal_suggestions,
             updated_at = now()
         RETURNING suppress_goal_suggestions",
    )
    .bind(chat_id)
    .bind(suppress)
    .fetch_one(db)
    .await
}

/// Lists background tasks linked to a Persona Stream, newest first.
pub async fn list_stream_goal_runs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    parent_stream_chat_id: Uuid,
    include_finished: bool,
    limit: i64,
) -> Result<Vec<GoalRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, chat_id, status, title, original_prompt,
            worker_persona_id, verifier_persona_id, verifier_harness, verifier_model,
            verifier_effort, criteria_json, protected_paths, approved_protected_exceptions,
            max_iterations, max_tokens, max_spend_usd, max_wall_clock_sec, stall_threshold,
            auto_continue_sec, current_iteration, consecutive_no_progress, last_brief_hash,
            start_commit_sha, tokens_used_worker, tokens_used_verifier, spend_usd_worker,
            spend_usd_verifier, elapsed_wall_sec, pause_reason, pause_summary, pause_options_json,
            pending_steer_note, countdown_until, verifier_retry_count, started_at, completed_at,
            created_at, updated_at, surface, lifetime, budget_period, period_spend_usd,
            period_started_at, notify_policy_json, worker_harness, worker_model, worker_speed,
            source, quiet_wakes, last_wake_at, parent_stream_chat_id
         FROM goal_runs
         WHERE workspace_id = $1
           AND parent_stream_chat_id = $2
           AND ($3 OR status NOT IN ('done', 'stopped'))
         ORDER BY created_at DESC
         LIMIT $4",
    )
    .bind(workspace_id)
    .bind(parent_stream_chat_id)
    .bind(include_finished)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Links an existing background task to its owning Persona Stream.
pub async fn set_goal_parent_stream_chat_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    parent_stream_chat_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE goal_runs SET parent_stream_chat_id = $2, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(parent_stream_chat_id)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vesper_db::testdb;

    async fn seed_chat(pool: &sqlx::PgPool) -> (Uuid, Uuid) {
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('Goal Test', 'goal-test-' || substr(md5(random()::text), 1, 8)) RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, role_title, password_hash)
             VALUES ($1, 'Liam', 'liam@test.local', 'LM', 'Eng', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle, color_index, role, specialty, model)
             VALUES ($1, 'Judy', 'judy-' || substr(md5(random()::text), 1, 8), 0, 'coder', 'engineering', 'opus') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .unwrap();
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Goal Chat', $2, $3, 'claude-code', 'opus') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(pool)
        .await
        .unwrap();
        (ws_id, chat_id)
    }

    #[tokio::test]
    async fn goal_run_lifecycle_and_proposals_roundtrip() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let (ws_id, chat_id) = seed_chat(&db.pool).await;

        assert!(
            !get_goal_chat_suppress_suggestions(&db.pool, chat_id)
                .await
                .unwrap()
        );
        assert!(
            set_goal_chat_suppress_suggestions(&db.pool, chat_id, true)
                .await
                .unwrap()
        );
        assert!(
            get_goal_chat_suppress_suggestions(&db.pool, chat_id)
                .await
                .unwrap()
        );

        let prop = create_goal_proposal(
            &db.pool,
            &CreateGoalProposalParams {
                workspace_id: ws_id,
                chat_id,
                turn_id: None,
                proposed_by_persona_id: None,
                mode: GOAL_PROPOSAL_MODE_CONTRACT,
                rationale_bullets_json: &json!(["Checkable end state"]),
                estimate_json: &json!({"iterations": "3-5"}),
                draft_contract_json: &json!({"title": "Port sync"}),
            },
        )
        .await
        .unwrap();
        assert_eq!(prop.status, GOAL_PROPOSAL_STATUS_PENDING);

        let decided = decide_goal_proposal(&db.pool, prop.id, ws_id, GOAL_PROPOSAL_STATUS_ACCEPTED)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(decided.status, GOAL_PROPOSAL_STATUS_ACCEPTED);

        let protected = vec!["tests/**".to_string(), ".vesper/gates.yaml".to_string()];
        let run = create_goal_run(
            &db.pool,
            &CreateGoalRunParams {
                workspace_id: ws_id,
                chat_id,
                status: GOAL_STATUS_RUNNING_WORKER,
                title: "Port sync to Rust",
                original_prompt: "Port sync and delete Go path",
                worker_persona_id: None,
                verifier_persona_id: None,
                verifier_harness: "codex",
                verifier_model: "astra-6.3",
                verifier_effort: "high",
                criteria_json: &json!([
                    {"id": "c1", "text": "Go path deleted", "source": "your message", "status": "pending", "evidence": ""},
                    {"id": "c2", "text": "PR gates pass", "source": "Space PR gates", "status": "pending", "evidence": ""}
                ]),
                protected_paths: &protected,
                max_iterations: 12,
                max_tokens: 4_000_000,
                max_spend_usd: 25.0,
                max_wall_clock_sec: 21_600,
                stall_threshold: 2,
                auto_continue_sec: 30,
                start_commit_sha: "abc1234",
                shape: GoalRunShape::default(),
            },
        )
        .await
        .unwrap();
        assert_eq!(run.auto_continue_sec, 30);
        assert_eq!(run.status, GOAL_STATUS_RUNNING_WORKER);

        let iter1 = create_goal_iteration(&db.pool, run.id, 1, None, "Initial brief", 2)
            .await
            .unwrap();
        assert_eq!(iter1.iteration_num, 1);

        let settled = record_worker_turn_settled(
            &db.pool,
            &WorkerTurnSettledParams {
                id: run.id,
                next_status: GOAL_STATUS_VERIFYING,
                add_worker_tokens: 120_000,
                add_worker_spend_usd: 1.5,
                elapsed_wall_sec: 300,
                pause_reason: "",
                pause_summary: "",
                pause_options_json: &json!([]),
            },
        )
        .await
        .unwrap();
        assert_eq!(settled.status, GOAL_STATUS_VERIFYING);
        assert_eq!(settled.tokens_used_worker, 120_000);

        let due_at = Utc::now() - chrono::Duration::seconds(5);
        let verdict = record_verdict_applied(
            &db.pool,
            &VerdictAppliedParams {
                id: run.id,
                next_status: GOAL_STATUS_COUNTDOWN_NEXT,
                criteria_json: &json!([
                    {"id": "c1", "text": "Go path deleted", "source": "your message", "status": "met", "evidence": "0 callers"},
                    {"id": "c2", "text": "PR gates pass", "source": "Space PR gates", "status": "unmet", "evidence": "clippy"}
                ]),
                consecutive_no_progress: 0,
                last_brief_hash: "hash1",
                add_verifier_tokens: 40_000,
                add_verifier_spend_usd: 0.4,
                elapsed_wall_sec: 360,
                pause_reason: "",
                pause_summary: "",
                pause_options_json: &json!([]),
                countdown_until: Some(due_at),
                add_quiet_wakes: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(verdict.status, GOAL_STATUS_COUNTDOWN_NEXT);

        let due = list_due_countdown_goal_runs(&db.pool, 10).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, run.id);

        let active_chats = list_active_goal_chat_ids(&db.pool, ws_id).await.unwrap();
        assert_eq!(active_chats, vec![chat_id]);

        let extended = extend_goal_budget(&db.pool, run.id, 4, 1_000_000, 10.0, 3600)
            .await
            .unwrap();
        assert_eq!(extended.max_iterations, 16);
        assert_eq!(extended.max_spend_usd, 35.0);

        let excepted = append_approved_protected_exception(&db.pool, run.id, "tests/pool.rs")
            .await
            .unwrap();
        assert_eq!(
            excepted.approved_protected_exceptions,
            vec!["tests/pool.rs".to_string()]
        );

        let _iter2 = create_goal_iteration(&db.pool, run.id, 2, None, "Fix clippy", 2)
            .await
            .unwrap();
        let rewound_count = rewind_goal_iterations_after(&db.pool, run.id, 1)
            .await
            .unwrap();
        assert_eq!(rewound_count, 1);
        let latest = get_latest_goal_iteration(&db.pool, run.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.iteration_num, 1);
    }
}
