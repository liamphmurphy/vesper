//! Port of `server/internal/store/queries/scheduled_tasks.sql` (sqlc's
//! `server/internal/store/scheduled_tasks.sql.go`).
//!
//! Scheduled tasks are private to one person: every read and write by a
//! person filters by workspace and user.

use super::models::{ScheduledTask, ScheduledTaskRun};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// The columns of a `scheduled_tasks` row, in table order (sqlc's expansion
/// of `*`).
const TASK_COLUMNS: &str = "id, workspace_id, user_id, name, kind, instructions, workflow_id, persona_id, connector_ids, frequency, weekdays, month_day, at_time, timezone, cron, enabled, max_minutes, max_cost_micros, next_run_at, revision, created_at, updated_at, custom_app_id, custom_app_tool, custom_app_args, space_id, chat_id, fresh_chat_per_run, fresh_context_per_run";

/// A `workflow_runs` row (Go's `store.WorkflowRun`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct WorkflowRun {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub workflow_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub name: String,
    pub version: i32,
    pub graph: serde_json::Value,
    pub input: String,
    pub state: String,
    pub revision_note: String,
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub trigger_id: Option<Uuid>,
    pub origin_workflow_run_id: Option<Uuid>,
    pub causation_depth: i32,
    pub untrusted_input: bool,
}

/// A row of [`active_scheduled_runs`] (sqlc's `ActiveScheduledRunsRow`): the
/// run with its task's owner, kind and limits.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ActiveScheduledRunsRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub workflow_run_id: Option<Uuid>,
    pub trigger: String,
    pub state: String,
    pub summary: String,
    pub error: String,
    pub cost_micros: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub trigger_message_id: Option<Uuid>,
    pub fresh_context: bool,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub max_minutes: Option<i32>,
    pub max_cost_micros: Option<i64>,
}

/// ActiveScheduledRuns.
pub async fn active_scheduled_runs<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<ActiveScheduledRunsRow>> {
    sqlx::query_as(
        "SELECT r.id, r.task_id, r.chat_id, r.workflow_run_id, r.trigger, r.state, r.summary, r.error, r.cost_micros, r.started_at, r.finished_at, r.trigger_message_id, r.fresh_context, t.workspace_id, t.user_id, t.kind, t.max_minutes, t.max_cost_micros
FROM scheduled_task_runs r JOIN scheduled_tasks t ON t.id = r.task_id
WHERE r.state IN ('running', 'waiting') ORDER BY r.started_at LIMIT 200",
    )
    .fetch_all(db)
    .await
}

/// AdvanceScheduledTask.
pub async fn advance_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    next_run_at: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE scheduled_tasks SET next_run_at = $2 WHERE id = $1")
        .bind(id)
        .bind(next_run_at)
        .execute(db)
        .await?;
    Ok(())
}

/// Parameters of [`attach_scheduled_run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachScheduledRunParams {
    pub id: Uuid,
    pub chat_id: Option<Uuid>,
    pub workflow_run_id: Option<Uuid>,
    pub trigger_message_id: Option<Uuid>,
    pub fresh_context: bool,
}

/// AttachScheduledRun.
pub async fn attach_scheduled_run<'e>(
    db: impl PgExecutor<'e>,
    p: &AttachScheduledRunParams,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE scheduled_task_runs
SET chat_id = $2, workflow_run_id = $3, trigger_message_id = $4, fresh_context = $5
WHERE id = $1",
    )
    .bind(p.id)
    .bind(p.chat_id)
    .bind(p.workflow_run_id)
    .bind(p.trigger_message_id)
    .bind(p.fresh_context)
    .execute(db)
    .await?;
    Ok(())
}

/// CreateScheduledRun.
pub async fn create_scheduled_run<'e>(
    db: impl PgExecutor<'e>,
    task_id: Uuid,
    trigger: &str,
) -> sqlx::Result<Option<ScheduledTaskRun>> {
    sqlx::query_as(
        "INSERT INTO scheduled_task_runs (task_id, trigger) VALUES ($1, $2) RETURNING id, task_id, chat_id, workflow_run_id, trigger, state, summary, error, cost_micros, started_at, finished_at, trigger_message_id, fresh_context",
    )
    .bind(task_id)
    .bind(trigger)
    .fetch_optional(db)
    .await
}

/// Parameters of [`create_scheduled_task`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateScheduledTaskParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub kind: String,
    pub instructions: String,
    pub workflow_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub connector_ids: Vec<Uuid>,
    pub custom_app_id: Option<Uuid>,
    pub custom_app_tool: String,
    pub custom_app_args: serde_json::Value,
    pub frequency: String,
    pub weekdays: Vec<i32>,
    pub month_day: i32,
    pub at_time: String,
    pub timezone: String,
    pub cron: String,
    pub enabled: bool,
    pub fresh_chat_per_run: bool,
    pub fresh_context_per_run: bool,
    pub max_minutes: Option<i32>,
    pub max_cost_micros: Option<i64>,
    pub next_run_at: Option<DateTime<Utc>>,
}

/// CreateScheduledTask: scheduled tasks are private to one person.
pub async fn create_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateScheduledTaskParams,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO scheduled_tasks (
  workspace_id, user_id, name, kind, instructions, workflow_id, persona_id, space_id, chat_id,
  connector_ids, custom_app_id, custom_app_tool, custom_app_args,
  frequency, weekdays, month_day, at_time, timezone, cron, enabled,
  fresh_chat_per_run, fresh_context_per_run, max_minutes, max_cost_micros, next_run_at
)
VALUES (
  $1, $2, $3, $4, $5, $6, $7, $8, $9,
  $10, $11, $12, $13,
  $14, $15, $16, $17, $18, $19, $20,
  $21, $22, $23, $24, $25
) RETURNING {TASK_COLUMNS}"
    )))
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.name)
    .bind(&p.kind)
    .bind(&p.instructions)
    .bind(p.workflow_id)
    .bind(p.persona_id)
    .bind(p.space_id)
    .bind(p.chat_id)
    .bind(&p.connector_ids)
    .bind(p.custom_app_id)
    .bind(&p.custom_app_tool)
    .bind(&p.custom_app_args)
    .bind(&p.frequency)
    .bind(&p.weekdays)
    .bind(p.month_day)
    .bind(&p.at_time)
    .bind(&p.timezone)
    .bind(&p.cron)
    .bind(p.enabled)
    .bind(p.fresh_chat_per_run)
    .bind(p.fresh_context_per_run)
    .bind(p.max_minutes)
    .bind(p.max_cost_micros)
    .bind(p.next_run_at)
    .fetch_optional(db)
    .await
}

/// DeleteScheduledTask. Returns the rows deleted.
pub async fn delete_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        "DELETE FROM scheduled_tasks WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

/// Parameters of [`finish_scheduled_run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishScheduledRunParams {
    pub id: Uuid,
    pub state: String,
    pub summary: String,
    pub error: String,
    pub cost_micros: i64,
}

/// FinishScheduledRun.
pub async fn finish_scheduled_run<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishScheduledRunParams,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE scheduled_task_runs SET state = $2, summary = $3, error = $4, cost_micros = $5, finished_at = now() WHERE id = $1 AND state IN ('running', 'waiting')",
    )
    .bind(p.id)
    .bind(&p.state)
    .bind(&p.summary)
    .bind(&p.error)
    .bind(p.cost_micros)
    .execute(db)
    .await?;
    Ok(())
}

/// GetScheduledTask.
pub async fn get_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// GetScheduledTaskByChat.
pub async fn get_scheduled_task_by_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE chat_id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(chat_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// GetWorkflowRunByID.
pub async fn get_workflow_run_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// HasActiveScheduledRun: true when this task already has a run in flight
/// OR its persistent chat is actively answering the person (never collide
/// with a live conversation).
pub async fn has_active_scheduled_run<'e>(
    db: impl PgExecutor<'e>,
    task_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT (
  EXISTS (SELECT 1 FROM scheduled_task_runs WHERE task_id = $1 AND state IN ('running', 'waiting'))
  OR EXISTS (
    SELECT 1 FROM scheduled_tasks t
    JOIN chat_sessions c ON c.id = t.chat_id
    WHERE t.id = $1 AND NOT t.fresh_chat_per_run AND c.state = 'running'
  )
)::bool",
    )
    .bind(task_id)
    .fetch_one(db)
    .await
}

/// LastAssistantBody.
pub async fn last_assistant_body<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// The result of [`last_assistant_reply_after_message`] (sqlc's
/// `LastAssistantReplyAfterMessageRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LastAssistantReplyAfterMessageRow {
    pub body_md: String,
    pub usage: Option<serde_json::Value>,
}

/// LastAssistantReplyAfterMessage: assistant reply produced for a specific
/// trigger message in a persistent recurring chat: searches messages
/// strictly after the trigger and before any subsequent user message.
pub async fn last_assistant_reply_after_message<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    trigger_message_id: Uuid,
) -> sqlx::Result<Option<LastAssistantReplyAfterMessageRow>> {
    sqlx::query_as(
        "WITH trig AS (
  SELECT cm.seq AS trig_seq
  FROM chat_messages cm
  WHERE cm.id = $2::uuid
    AND cm.session_id = $1::uuid
), next_user AS (
  SELECT min(u.seq) AS next_seq
  FROM chat_messages u
  JOIN trig ON u.seq > trig.trig_seq
  WHERE u.session_id = $1::uuid
    AND u.role = 'user'
)
SELECT m.body_md, m.usage
FROM chat_messages m
JOIN trig ON m.seq > trig.trig_seq
LEFT JOIN next_user ON true
WHERE m.session_id = $1::uuid
  AND m.role = 'assistant'
  AND (next_user.next_seq IS NULL OR m.seq < next_user.next_seq)
ORDER BY m.seq DESC
LIMIT 1",
    )
    .bind(session_id)
    .bind(trigger_message_id)
    .fetch_optional(db)
    .await
}

/// ListScheduledTasks.
pub async fn list_scheduled_tasks<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE workspace_id = $1 AND user_id = $2 ORDER BY created_at, id"
    )))
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// NextDueScheduledTask: however many times a task came due while Vesper
/// was off, it is claimed once: the caller moves next_run_at past now in the
/// same transaction.
pub async fn next_due_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TASK_COLUMNS} FROM scheduled_tasks WHERE enabled AND next_run_at <= now() ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED"
    )))
    .fetch_optional(db)
    .await
}

/// A row of [`recent_scheduled_runs`] (sqlc's `RecentScheduledRunsRow`): a
/// run with its rank among its task's runs, newest first.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RecentScheduledRunsRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub workflow_run_id: Option<Uuid>,
    pub trigger: String,
    pub state: String,
    pub summary: String,
    pub error: String,
    pub cost_micros: i64,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub trigger_message_id: Option<Uuid>,
    pub fresh_context: bool,
    pub n: i64,
}

/// RecentScheduledRuns: each of the person's tasks' latest runs, newest
/// first (up to 25 per task for 30d inspector stats).
pub async fn recent_scheduled_runs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<RecentScheduledRunsRow>> {
    sqlx::query_as(
        "SELECT id, task_id, chat_id, workflow_run_id, trigger, state, summary, error, cost_micros, started_at, finished_at, trigger_message_id, fresh_context, n FROM (
  SELECT r.id, r.task_id, r.chat_id, r.workflow_run_id, r.trigger, r.state, r.summary, r.error, r.cost_micros, r.started_at, r.finished_at, r.trigger_message_id, r.fresh_context, row_number() OVER (PARTITION BY r.task_id ORDER BY r.started_at DESC, r.id DESC) AS n
  FROM scheduled_task_runs r JOIN scheduled_tasks t ON t.id = r.task_id
  WHERE t.workspace_id = $1 AND t.user_id = $2
) ranked WHERE n <= 25 ORDER BY started_at DESC, id DESC",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// A row of [`scheduled_runs_for_messages`] (sqlc's
/// `ScheduledRunsForMessagesRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ScheduledRunsForMessagesRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub trigger_message_id: Option<Uuid>,
    pub trigger: String,
    pub state: String,
    pub fresh_context: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub cost_micros: i64,
    pub error: String,
}

/// ScheduledRunsForMessages.
pub async fn scheduled_runs_for_messages<'e>(
    db: impl PgExecutor<'e>,
    message_ids: &[Uuid],
) -> sqlx::Result<Vec<ScheduledRunsForMessagesRow>> {
    sqlx::query_as(
        "SELECT id, task_id, trigger_message_id, trigger, state, fresh_context, started_at, finished_at, cost_micros, error
FROM scheduled_task_runs
WHERE trigger_message_id = ANY($1::uuid[])",
    )
    .bind(message_ids)
    .fetch_all(db)
    .await
}

/// A row of [`scheduled_tasks_for_chats`] (sqlc's
/// `ScheduledTasksForChatsRow`). With no run yet, `last_run_state` and
/// `last_run_error` are empty and `last_run_at` is the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ScheduledTasksForChatsRow {
    pub chat_id: Uuid,
    pub is_persistent_thread: bool,
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub frequency: String,
    pub weekdays: Vec<i32>,
    pub month_day: i32,
    pub at_time: String,
    pub timezone: String,
    pub cron: String,
    pub next_run_at: Option<DateTime<Utc>>,
    pub fresh_chat_per_run: bool,
    pub fresh_context_per_run: bool,
    pub revision: i32,
    pub last_run_state: String,
    pub last_run_at: DateTime<Utc>,
    pub last_run_error: String,
}

/// ScheduledTasksForChats: batch lookup of scheduled task metadata for a set
/// of chats: either the task that owns the chat as its persistent thread, or
/// the task whose run spawned a per-run chat.
pub async fn scheduled_tasks_for_chats<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    chat_ids: &[Uuid],
) -> sqlx::Result<Vec<ScheduledTasksForChatsRow>> {
    sqlx::query_as(
        "SELECT
  c.id AS chat_id,
  coalesce(t.chat_id = c.id, false)::bool AS is_persistent_thread,
  t.id, t.name, t.enabled, t.frequency, t.weekdays, t.month_day, t.at_time, t.timezone, t.cron,
  t.next_run_at, t.fresh_chat_per_run, t.fresh_context_per_run, t.revision,
  coalesce(lr.state, '')::text AS last_run_state,
  coalesce(lr.started_at, to_timestamp(0))::timestamptz AS last_run_at,
  coalesce(lr.error, '')::text AS last_run_error
FROM chat_sessions c
JOIN LATERAL (
  SELECT st.id, st.workspace_id, st.user_id, st.name, st.kind, st.instructions, st.workflow_id, st.persona_id, st.connector_ids, st.frequency, st.weekdays, st.month_day, st.at_time, st.timezone, st.cron, st.enabled, st.max_minutes, st.max_cost_micros, st.next_run_at, st.revision, st.created_at, st.updated_at, st.custom_app_id, st.custom_app_tool, st.custom_app_args, st.space_id, st.chat_id, st.fresh_chat_per_run, st.fresh_context_per_run
  FROM scheduled_tasks st
  WHERE st.workspace_id = $1
    AND st.user_id = $2
    AND (
      st.chat_id = c.id
      OR EXISTS (SELECT 1 FROM scheduled_task_runs sr WHERE sr.task_id = st.id AND sr.chat_id = c.id)
    )
  ORDER BY coalesce(st.chat_id = c.id, false) DESC, st.updated_at DESC
  LIMIT 1
) t ON true
LEFT JOIN LATERAL (
  SELECT r.id, r.state, r.started_at, r.error
  FROM scheduled_task_runs r
  WHERE r.task_id = t.id
  ORDER BY r.started_at DESC, r.id DESC
  LIMIT 1
) lr ON true
WHERE c.id = ANY($3::uuid[])",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(chat_ids)
    .fetch_all(db)
    .await
}

/// SetScheduledRunState.
pub async fn set_scheduled_run_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE scheduled_task_runs SET state = $2 WHERE id = $1 AND state IN ('running', 'waiting')",
    )
    .bind(id)
    .bind(state)
    .execute(db)
    .await?;
    Ok(())
}

/// SetScheduledTaskChat.
pub async fn set_scheduled_task_chat<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Option<Uuid>,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE scheduled_tasks SET chat_id = $2, updated_at = now() WHERE id = $1 RETURNING {TASK_COLUMNS}"
    )))
    .bind(id)
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// Parameters of [`update_scheduled_task`].
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateScheduledTaskParams {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub revision: i32,
    pub name: String,
    pub kind: String,
    pub instructions: String,
    pub workflow_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub connector_ids: Vec<Uuid>,
    pub custom_app_id: Option<Uuid>,
    pub custom_app_tool: String,
    pub custom_app_args: serde_json::Value,
    pub frequency: String,
    pub weekdays: Vec<i32>,
    pub month_day: i32,
    pub at_time: String,
    pub timezone: String,
    pub cron: String,
    pub enabled: bool,
    pub fresh_chat_per_run: bool,
    pub fresh_context_per_run: bool,
    pub max_minutes: Option<i32>,
    pub max_cost_micros: Option<i64>,
    pub next_run_at: Option<DateTime<Utc>>,
}

/// UpdateScheduledTask: returns no row when the revision is stale.
pub async fn update_scheduled_task<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateScheduledTaskParams,
) -> sqlx::Result<Option<ScheduledTask>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE scheduled_tasks
SET name = $4, kind = $5, instructions = $6, workflow_id = $7, persona_id = $8, space_id = $9, chat_id = $10,
    connector_ids = $11, custom_app_id = $12, custom_app_tool = $13, custom_app_args = $14,
    frequency = $15, weekdays = $16, month_day = $17, at_time = $18, timezone = $19, cron = $20, enabled = $21,
    fresh_chat_per_run = $22, fresh_context_per_run = $23, max_minutes = $24, max_cost_micros = $25, next_run_at = $26,
    revision = revision + 1, updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND revision = $3 RETURNING {TASK_COLUMNS}"
    )))
    .bind(p.id)
    .bind(p.workspace_id)
    .bind(p.revision)
    .bind(&p.name)
    .bind(&p.kind)
    .bind(&p.instructions)
    .bind(p.workflow_id)
    .bind(p.persona_id)
    .bind(p.space_id)
    .bind(p.chat_id)
    .bind(&p.connector_ids)
    .bind(p.custom_app_id)
    .bind(&p.custom_app_tool)
    .bind(&p.custom_app_args)
    .bind(&p.frequency)
    .bind(&p.weekdays)
    .bind(p.month_day)
    .bind(&p.at_time)
    .bind(&p.timezone)
    .bind(&p.cron)
    .bind(p.enabled)
    .bind(p.fresh_chat_per_run)
    .bind(p.fresh_context_per_run)
    .bind(p.max_minutes)
    .bind(p.max_cost_micros)
    .bind(p.next_run_at)
    .fetch_optional(db)
    .await
}

#[cfg(test)]
#[path = "scheduled_tasks_tests.rs"]
mod tests;
