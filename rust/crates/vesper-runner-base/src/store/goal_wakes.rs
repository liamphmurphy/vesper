//! Standing goals: wake sources, the wake-event log and per-period budgets.
//!
//! A standing goal parks in `waiting_wake` after a quiet or notify verdict.
//! Its wake sources (a schedule, an interval or a trigger kind with a filter)
//! start the next wake; every request, started or not, lands in
//! `goal_wake_events`, whose dedup key makes a redelivered event a no-op.
//! A request that arrives while the goal is busy is queued, and the queued
//! requests start the next wake together once the goal parks again.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, Result};
use uuid::Uuid;

use super::models::{GoalIteration, GoalRun, GoalWakeEvent, GoalWakeSource};

pub const GOAL_STATUS_WAITING_WAKE: &str = "waiting_wake";

pub const GOAL_LIFETIME_BOUNDED: &str = "bounded";
pub const GOAL_LIFETIME_STANDING: &str = "standing";

pub const GOAL_SURFACE_CHAT: &str = "chat";
pub const GOAL_SURFACE_WISP: &str = "wisp";

pub const WAKE_SOURCE_SCHEDULE: &str = "schedule";
pub const WAKE_SOURCE_INTERVAL: &str = "interval";
pub const WAKE_SOURCE_TRIGGER: &str = "trigger";

pub const WAKE_KIND_RELEASE: &str = "release";
pub const WAKE_KIND_MANUAL: &str = "manual";
pub const WAKE_KIND_CATCH_UP: &str = "catch_up";

pub const WAKE_OUTCOME_STARTED: &str = "started";
pub const WAKE_OUTCOME_QUEUED: &str = "queued";
pub const WAKE_OUTCOME_SKIPPED: &str = "skipped";

pub const STANDING_VERDICT_QUIET: &str = "quiet";
pub const STANDING_VERDICT_NOTIFY: &str = "notify";
pub const STANDING_VERDICT_NEEDS_YOU: &str = "needs_you";
pub const STANDING_VERDICT_DONE: &str = "done";
pub const STANDING_VERDICT_BLOCKED: &str = "blocked";

#[derive(Debug, Clone)]
pub struct InsertWakeSourceParams<'a> {
    pub workspace_id: Uuid,
    pub goal_run_id: Uuid,
    pub kind: &'a str,
    pub label: &'a str,
    pub frequency: &'a str,
    pub weekdays: &'a [i32],
    pub month_day: i32,
    pub at_time: &'a str,
    pub timezone: &'a str,
    pub cron: &'a str,
    pub interval_sec: i32,
    pub trigger_kind: &'a str,
    pub filter_json: &'a Value,
    pub next_wake_at: Option<DateTime<Utc>>,
}

pub async fn insert_goal_wake_source<'e>(
    db: impl PgExecutor<'e>,
    arg: &InsertWakeSourceParams<'_>,
) -> Result<GoalWakeSource> {
    sqlx::query_as(
        "INSERT INTO goal_wake_sources (
            workspace_id, goal_run_id, kind, label, frequency, weekdays, month_day,
            at_time, timezone, cron, interval_sec, trigger_kind, filter_json, next_wake_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
         RETURNING id, workspace_id, goal_run_id, kind, label, frequency, weekdays, month_day,
            at_time, timezone, cron, interval_sec, trigger_kind, filter_json, enabled,
            next_wake_at, last_fired_at, created_at, updated_at",
    )
    .bind(arg.workspace_id)
    .bind(arg.goal_run_id)
    .bind(arg.kind)
    .bind(arg.label)
    .bind(arg.frequency)
    .bind(arg.weekdays)
    .bind(arg.month_day)
    .bind(arg.at_time)
    .bind(arg.timezone)
    .bind(arg.cron)
    .bind(arg.interval_sec)
    .bind(arg.trigger_kind)
    .bind(arg.filter_json)
    .bind(arg.next_wake_at)
    .fetch_one(db)
    .await
}

pub async fn list_goal_wake_sources<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
) -> Result<Vec<GoalWakeSource>> {
    sqlx::query_as(
        "SELECT id, workspace_id, goal_run_id, kind, label, frequency, weekdays, month_day,
            at_time, timezone, cron, interval_sec, trigger_kind, filter_json, enabled,
            next_wake_at, last_fired_at, created_at, updated_at
         FROM goal_wake_sources WHERE goal_run_id = $1
         ORDER BY created_at, id",
    )
    .bind(goal_run_id)
    .fetch_all(db)
    .await
}

/// Drops a goal's wake sources so an accepted contract update can replace them.
pub async fn delete_goal_wake_sources<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM goal_wake_sources WHERE goal_run_id = $1")
            .bind(goal_run_id)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// Claims schedule and interval sources that are due, for goals that can
/// still wake. Run it in a transaction and advance each claimed source before
/// committing; `SKIP LOCKED` keeps two sweepers off the same row.
pub async fn claim_due_goal_wake_sources<'e>(
    db: impl PgExecutor<'e>,
    limit: i64,
) -> Result<Vec<GoalWakeSource>> {
    sqlx::query_as(
        "SELECT s.id, s.workspace_id, s.goal_run_id, s.kind, s.label, s.frequency, s.weekdays,
            s.month_day, s.at_time, s.timezone, s.cron, s.interval_sec, s.trigger_kind,
            s.filter_json, s.enabled, s.next_wake_at, s.last_fired_at, s.created_at, s.updated_at
         FROM goal_wake_sources s
         JOIN goal_runs g ON g.id = s.goal_run_id
         JOIN chat_sessions c ON c.id = g.chat_id
         JOIN wisp_settings w ON w.workspace_id=g.workspace_id AND w.user_id=c.created_by AND w.enabled
         WHERE s.enabled
           AND s.kind IN ('schedule', 'interval')
           AND s.next_wake_at IS NOT NULL
           AND s.next_wake_at <= now()
           AND g.lifetime = 'standing'
           AND g.status NOT IN ('done', 'stopped')
         ORDER BY s.next_wake_at
         LIMIT $1
         FOR UPDATE OF s SKIP LOCKED",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Moves a source's next wake forward; `fired` also stamps `last_fired_at`.
pub async fn advance_goal_wake_source<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    next_wake_at: Option<DateTime<Utc>>,
    fired: bool,
) -> Result<()> {
    sqlx::query(
        "UPDATE goal_wake_sources
         SET next_wake_at = $2,
             last_fired_at = CASE WHEN $3 THEN now() ELSE last_fired_at END,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(next_wake_at)
    .bind(fired)
    .execute(db)
    .await?;
    Ok(())
}

/// Enabled trigger sources of one kind in a workspace whose standing goal can
/// still wake, with the goal chat's owner so callers can scope to the user an
/// event belongs to.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TriggerWakeSourceRow {
    pub id: Uuid,
    pub goal_run_id: Uuid,
    pub label: String,
    pub filter_json: Value,
    pub owner_id: Uuid,
    /// The goal's chat, so an event the goal itself caused doesn't wake it.
    pub chat_id: Uuid,
}

pub async fn list_trigger_wake_sources<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    trigger_kind: &str,
) -> Result<Vec<TriggerWakeSourceRow>> {
    sqlx::query_as(
        "SELECT s.id, s.goal_run_id, s.label, s.filter_json, c.created_by AS owner_id,
            g.chat_id
         FROM goal_wake_sources s
         JOIN goal_runs g ON g.id = s.goal_run_id
         JOIN chat_sessions c ON c.id = g.chat_id
         JOIN wisp_settings w ON w.workspace_id=g.workspace_id AND w.user_id=c.created_by AND w.enabled
         WHERE s.workspace_id = $1
           AND s.enabled
           AND s.kind = 'trigger'
           AND s.trigger_kind = $2
           AND g.lifetime = 'standing'
           AND g.status NOT IN ('done', 'stopped')
         ORDER BY s.created_at, s.id",
    )
    .bind(workspace_id)
    .bind(trigger_kind)
    .fetch_all(db)
    .await
}

pub async fn mark_goal_wake_source_fired<'e>(db: impl PgExecutor<'e>, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE goal_wake_sources SET last_fired_at = now(), updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct InsertWakeEventParams<'a> {
    pub goal_run_id: Uuid,
    pub wake_source_id: Option<Uuid>,
    pub source_kind: &'a str,
    pub dedup_key: &'a str,
    pub outcome: &'a str,
    pub detail: &'a str,
    pub summary: &'a str,
    pub payload_json: &'a Value,
    pub untrusted: bool,
}

/// Logs a wake request. Returns `None` when a request with the same non-empty
/// dedup key was already logged for this goal: the caller treats that as a
/// duplicate and changes nothing else.
pub async fn insert_goal_wake_event<'e>(
    db: impl PgExecutor<'e>,
    arg: &InsertWakeEventParams<'_>,
) -> Result<Option<GoalWakeEvent>> {
    sqlx::query_as(
        "INSERT INTO goal_wake_events (
            goal_run_id, wake_source_id, source_kind, dedup_key, outcome, detail, summary,
            payload_json, untrusted
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (goal_run_id, dedup_key) WHERE dedup_key <> '' DO NOTHING
         RETURNING id, goal_run_id, wake_source_id, source_kind, dedup_key, outcome, detail,
            summary, payload_json, untrusted, created_at",
    )
    .bind(arg.goal_run_id)
    .bind(arg.wake_source_id)
    .bind(arg.source_kind)
    .bind(arg.dedup_key)
    .bind(arg.outcome)
    .bind(arg.detail)
    .bind(arg.summary)
    .bind(arg.payload_json)
    .bind(arg.untrusted)
    .fetch_optional(db)
    .await
}

pub async fn goal_wake_event_exists<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
    dedup_key: &str,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM goal_wake_events WHERE goal_run_id = $1 AND dedup_key = $2
         )",
    )
    .bind(goal_run_id)
    .bind(dedup_key)
    .fetch_one(db)
    .await
}

pub async fn list_goal_wake_events<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
    limit: i64,
) -> Result<Vec<GoalWakeEvent>> {
    sqlx::query_as(
        "SELECT id, goal_run_id, wake_source_id, source_kind, dedup_key, outcome, detail,
            summary, payload_json, untrusted, created_at
         FROM goal_wake_events WHERE goal_run_id = $1
         ORDER BY created_at DESC, id DESC
         LIMIT $2",
    )
    .bind(goal_run_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Marks every queued request of a goal as started and returns them, oldest
/// first, so they become the events of the wake about to start.
pub async fn take_queued_goal_wake_events<'e>(
    db: impl PgExecutor<'e>,
    goal_run_id: Uuid,
) -> Result<Vec<GoalWakeEvent>> {
    sqlx::query_as(
        "UPDATE goal_wake_events SET outcome = 'started'
         WHERE goal_run_id = $1 AND outcome = 'queued'
         RETURNING id, goal_run_id, wake_source_id, source_kind, dedup_key, outcome, detail,
            summary, payload_json, untrusted, created_at",
    )
    .bind(goal_run_id)
    .fetch_all(db)
    .await
    .map(|mut rows: Vec<GoalWakeEvent>| {
        rows.sort_by_key(|r| (r.created_at, r.id));
        rows
    })
}

/// Standing goals parked in `waiting_wake` with queued requests to start.
pub async fn list_waiting_goals_with_queued_wakes<'e>(
    db: impl PgExecutor<'e>,
    limit: i64,
) -> Result<Vec<(Uuid, Uuid)>> {
    sqlx::query_as(
        "SELECT g.id, g.workspace_id FROM goal_runs g
         JOIN chat_sessions c ON c.id = g.chat_id
         JOIN wisp_settings w ON w.workspace_id=g.workspace_id AND w.user_id=c.created_by AND w.enabled
         WHERE g.status = 'waiting_wake'
           AND EXISTS (
               SELECT 1 FROM goal_wake_events e
               WHERE e.goal_run_id = g.id AND e.outcome = 'queued'
           )
         ORDER BY g.updated_at
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Records what started an iteration (the first call) and appends the event
/// to the events the wake is handling; later calls merge events in.
pub async fn append_goal_iteration_wake_event<'e>(
    db: impl PgExecutor<'e>,
    iteration_id: Uuid,
    wake_source: &str,
    event: &Value,
) -> Result<GoalIteration> {
    sqlx::query_as(
        "UPDATE goal_iterations
         SET wake_source = CASE WHEN wake_source = '' THEN $2 ELSE wake_source END,
             wake_events_json = wake_events_json || jsonb_build_array($3::jsonb)
         WHERE id = $1
         RETURNING id, goal_run_id, iteration_num, worker_turn_id, verifier_turn_id,
            brief_in, progress_json, checkpoint_sha, checkpoint_id, files_changed_count,
            criteria_met_count, criteria_total_count, verdict_status, verdict_json,
            integrity_flags_json, next_brief, brief_hash, worker_tokens, verifier_tokens,
            worker_cost_usd, verifier_cost_usd, duration_sec, rewound_at, created_at,
            completed_at, wake_source, wake_events_json, verdict, wisp_grant",
    )
    .bind(iteration_id)
    .bind(wake_source)
    .bind(event)
    .fetch_one(db)
    .await
}

/// Starts a new budget period: the per-period spend goes back to zero.
pub async fn roll_goal_budget_period<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    period_started_at: DateTime<Utc>,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET period_spend_usd = 0,
             period_started_at = $2,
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
            source, quiet_wakes, last_wake_at",
    )
    .bind(id)
    .bind(period_started_at)
    .fetch_one(db)
    .await
}

#[derive(Debug, Clone)]
pub struct StandingContractParams<'a> {
    pub id: Uuid,
    pub title: &'a str,
    pub criteria_json: &'a Value,
    pub notify_policy_json: &'a Value,
    pub budget_period: &'a str,
    pub max_spend_usd: f64,
    pub worker_speed: &'a str,
}

/// Applies an accepted contract update to a standing goal.
pub async fn update_standing_goal_contract<'e>(
    db: impl PgExecutor<'e>,
    arg: &StandingContractParams<'_>,
) -> Result<GoalRun> {
    sqlx::query_as(
        "UPDATE goal_runs
         SET title = $2,
             criteria_json = $3,
             notify_policy_json = $4,
             budget_period = $5,
             max_spend_usd = $6,
             worker_speed = $7,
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
            source, quiet_wakes, last_wake_at",
    )
    .bind(arg.id)
    .bind(arg.title)
    .bind(arg.criteria_json)
    .bind(arg.notify_policy_json)
    .bind(arg.budget_period)
    .bind(arg.max_spend_usd)
    .bind(arg.worker_speed)
    .fetch_one(db)
    .await
}

/// The person's standing goals (their Wisps and standing chat goals), newest
/// first, finished ones included when `include_finished`.
pub async fn list_standing_goal_runs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    include_finished: bool,
    limit: i64,
) -> Result<Vec<GoalRun>> {
    sqlx::query_as(
        "SELECT g.id, g.workspace_id, g.chat_id, g.status, g.title, g.original_prompt,
            g.worker_persona_id, g.verifier_persona_id, g.verifier_harness, g.verifier_model,
            g.verifier_effort, g.criteria_json, g.protected_paths, g.approved_protected_exceptions,
            g.max_iterations, g.max_tokens, g.max_spend_usd, g.max_wall_clock_sec, g.stall_threshold,
            g.auto_continue_sec, g.current_iteration, g.consecutive_no_progress, g.last_brief_hash,
            g.start_commit_sha, g.tokens_used_worker, g.tokens_used_verifier, g.spend_usd_worker,
            g.spend_usd_verifier, g.elapsed_wall_sec, g.pause_reason, g.pause_summary,
            g.pause_options_json, g.pending_steer_note, g.countdown_until, g.verifier_retry_count,
            g.started_at, g.completed_at, g.created_at, g.updated_at, g.surface, g.lifetime,
            g.budget_period, g.period_spend_usd, g.period_started_at, g.notify_policy_json,
            g.worker_harness, g.worker_model, g.worker_speed, g.source, g.quiet_wakes,
            g.last_wake_at
         FROM goal_runs g
         JOIN chat_sessions c ON c.id = g.chat_id
         WHERE g.workspace_id = $1
           AND c.created_by = $2
           AND (g.lifetime = 'standing' OR g.surface='wisp')
           AND ($3 OR g.status NOT IN ('done', 'stopped'))
         ORDER BY g.created_at DESC
         LIMIT $4",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(include_finished)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Missing grants (including after import) are deliberately off.
pub async fn wisps_enabled<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    Ok(wisp_settings(db, workspace_id, user_id).await?.0)
}

pub async fn wisp_settings<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<(bool, i64, bool)> {
    Ok(sqlx::query_as(
        "SELECT enabled, revision, auto_release FROM wisp_settings WHERE workspace_id=$1 AND user_id=$2",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?
    .unwrap_or_default())
}

pub async fn change_wisp_settings<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    enabled: bool,
    revision: i64,
) -> Result<Option<i64>> {
    let sql = if revision == 0 {
        "INSERT INTO wisp_settings (workspace_id,user_id,enabled,revision)
         SELECT $1,$2,$3,1 FROM users WHERE workspace_id=$1 AND id=$2 AND $4::bigint=0
         ON CONFLICT DO NOTHING RETURNING revision"
    } else {
        "UPDATE wisp_settings SET enabled=$3, auto_release=false, revision=revision+1,
             granted_at=CASE WHEN enabled=$3 THEN granted_at ELSE clock_timestamp() END,
             grant_id=CASE WHEN enabled=$3 THEN grant_id ELSE uuid_v7() END
         WHERE workspace_id=$1 AND user_id=$2 AND revision=$4 RETURNING revision"
    };
    sqlx::query_scalar(sql)
        .bind(workspace_id)
        .bind(user_id)
        .bind(enabled)
        .bind(revision)
        .fetch_optional(db)
        .await
}

/// Hold consent until the admission transaction finishes. A concurrent
/// disable may already hold the grant and be waiting for our goal lock.
/// NOWAIT makes that request win without a lock-order cycle.
pub async fn lock_wisp_permission<'e>(db: impl PgExecutor<'e>, chat_id: Uuid) -> Result<bool> {
    lock_wisp_permission_at(db, chat_id, None).await
}

pub async fn lock_wisp_permission_at<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    occurred_at: Option<DateTime<Utc>>,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT s.enabled FROM wisp_settings s JOIN chat_sessions c
          ON c.workspace_id=s.workspace_id AND c.created_by=s.user_id
         WHERE c.id=$1 AND ($2::timestamptz IS NULL OR s.granted_at <= $2) FOR SHARE OF s NOWAIT",
    )
    .bind(chat_id)
    .bind(occurred_at)
    .fetch_optional(db)
    .await?
    .unwrap_or(false))
}

pub async fn lock_owner_wisps<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<Vec<(Uuid, Uuid)>> {
    sqlx::query_as(
        "SELECT g.id,g.chat_id FROM goal_runs g JOIN chat_sessions c ON c.id=g.chat_id
         WHERE g.workspace_id=$1 AND c.created_by=$2 AND (g.lifetime='standing' OR g.surface='wisp')
           AND g.status NOT IN ('done','stopped')
         ORDER BY g.id FOR UPDATE OF g",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// Only stop a turn belonging to this goal. A parked Wisp can share a
/// visible conversation with unrelated work.
pub async fn has_open_wisp_turn<'e>(
    db: impl PgExecutor<'e>,
    goal_id: Uuid,
    run_id: Uuid,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM goal_iterations i JOIN run_turns t
           ON t.id IN (i.worker_turn_id,i.verifier_turn_id)
         WHERE i.goal_run_id=$1 AND t.run_id=$2 AND t.status <> 'done')",
    )
    .bind(goal_id)
    .bind(run_id)
    .fetch_one(db)
    .await
}

pub async fn park_disabled_wisp(conn: &mut sqlx::PgConnection, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE goal_wake_events SET outcome='skipped',detail='wisps_disabled'
         WHERE goal_run_id=$1 AND outcome='queued'",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    // Keep unresolved decisions and explicit sleep intact.
    sqlx::query(
        "UPDATE goal_runs SET status='paused_user',pause_reason='wisps_disabled',
             pause_summary='Wisps turned off. Resume this errand individually.',updated_at=now()
         WHERE id=$1 AND status NOT IN ('paused_needs_you','paused_user','done','stopped')",
    )
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// A fresh grant after disable or import cannot authorize an old worker or verifier.
pub async fn bind_wisp_grant<'e>(
    db: impl PgExecutor<'e>,
    iteration: Uuid,
    chat: Uuid,
) -> Result<()> {
    sqlx::query_scalar::<_, Uuid>(
        "UPDATE goal_iterations i SET wisp_grant=s.grant_id
         FROM chat_sessions c JOIN wisp_settings s
           ON c.workspace_id=s.workspace_id AND c.created_by=s.user_id
         WHERE c.id=$2 AND s.enabled AND i.id=$1 RETURNING i.id",
    )
    .bind(iteration)
    .bind(chat)
    .fetch_one(db)
    .await?;
    Ok(())
}

/// Keep the shared lock through assignment so Off and dispatch have a
/// single order even when compilation took longer than a settings change.
pub async fn turn_permitted(conn: &mut sqlx::PgConnection, turn: Uuid) -> Result<bool> {
    let row: Option<(bool, Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT g.lifetime='standing' OR g.surface='wisp',g.chat_id,i.wisp_grant
         FROM goal_iterations i JOIN goal_runs g ON g.id=i.goal_run_id
         WHERE i.worker_turn_id=$1 OR i.verifier_turn_id=$1",
    )
    .bind(turn)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((wisp, chat, grant)) = row else {
        return Ok(false);
    };
    if !wisp {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT s.enabled FROM chat_sessions c JOIN wisp_settings s
         ON c.workspace_id=s.workspace_id AND c.created_by=s.user_id
         WHERE c.id=$1 AND s.grant_id=$2 FOR SHARE OF s",
    )
    .bind(chat)
    .bind(grant)
    .fetch_optional(conn)
    .await?
    .unwrap_or(false))
}

#[cfg(test)]
#[path = "goal_wakes_tests.rs"]
mod tests;

/// Resolve the immutable turn association, including replacement verifier turns.
/// Never apply the Wisp's selection to an ordinary message in its parent chat.
#[derive(sqlx::FromRow)]
pub struct WispTurn {
    pub worker_persona_id: Option<Uuid>,
    pub effort: Option<String>,
    pub plan_only: bool,
}

pub async fn wisp_turn<'e>(
    db: impl PgExecutor<'e>,
    chat: Uuid,
    turn: Uuid,
) -> Result<Option<WispTurn>> {
    sqlx::query_as(
        "SELECT g.worker_persona_id, nullif(r.effort,'') AS effort, g.max_spend_usd=0 AS plan_only
         FROM goal_runs g JOIN goal_iterations i ON i.goal_run_id=g.id
         LEFT JOIN wisp_runtime_settings r ON r.goal_id=g.id
         WHERE g.chat_id=$1 AND (g.surface='wisp' OR g.lifetime='standing')
           AND $2 IN (i.worker_turn_id,i.verifier_turn_id)",
    )
    .bind(chat)
    .bind(turn)
    .fetch_optional(db)
    .await
}

/// The compiler has a turn ID. MCP grants are scoped to a run, so protect
/// the entire run while a restricted turn is open, including script calls.
pub async fn restricted_wisp_turn<'e>(
    db: impl PgExecutor<'e>,
    turn: Uuid,
    run: Option<Uuid>,
) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM run_turns t JOIN goal_iterations i ON t.id IN(i.worker_turn_id,i.verifier_turn_id)
        JOIN goal_runs g ON g.id=i.goal_run_id
        WHERE (t.id=$1 OR (t.run_id=$2 AND t.status<>'done'))
        AND (EXISTS (SELECT 1 FROM wisp_runtime_settings r WHERE r.goal_id=g.id AND r.read_only)
          OR g.surface='wisp' AND (g.source='automatic' OR i.wake_source='release' AND g.lifetime='standing' OR i.verifier_turn_id=t.id)))")
        .bind(turn).bind(run).fetch_one(db).await
}
