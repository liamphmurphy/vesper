//! Port of the sqlc queries in `server/internal/store/queries/research.sql` the
//! runs and runner packages call.

use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::{ResearchJob, ResearchTask};

// @port:workflows

// @port:automations

// @port:learning

/// Go's `store.ActiveResearchJobsRow`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ActiveResearchJobsRow {
    pub id: Uuid,
    pub chat_id: Uuid,
}

/// Go's `store.ListResearchTasksRow`: a task with its run's state, cost and
/// progress.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListResearchTasksRow {
    pub id: Uuid,
    pub job_id: Uuid,
    pub run_id: Uuid,
    pub seq: i32,
    pub label: String,
    pub question: String,
    pub findings: serde_json::Value,
    pub run_state: String,
    pub cost_usd_micros: i64,
    pub sources_read: i32,
    pub reading: String,
}

/// ActiveResearchJobs.
pub async fn active_research_jobs<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<ActiveResearchJobsRow>> {
    sqlx::query_as(r#"SELECT id, chat_id FROM research_jobs WHERE state IN ('running', 'finishing', 'ready', 'writing') ORDER BY created_at LIMIT 50"#)
        .fetch_all(db)
        .await
}

/// `CreateResearchJob`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateResearchJobParams {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub user_id: Uuid,
    pub message_id: Option<Uuid>,
    pub title: String,
    pub max_sources: i32,
    pub max_minutes: i32,
    pub max_cost_micros: Option<i64>,
    pub kind: String,
    pub report_length: String,
    pub report_tone: String,
}

/// CreateResearchJob.
pub async fn create_research_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateResearchJobParams,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"INSERT INTO research_jobs (workspace_id, chat_id, user_id, message_id, title, max_sources, max_minutes, max_cost_micros, kind, report_length, report_tone)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone"#)
        .bind(p.workspace_id)
        .bind(p.chat_id)
        .bind(p.user_id)
        .bind(p.message_id)
        .bind(&p.title)
        .bind(p.max_sources)
        .bind(p.max_minutes)
        .bind(p.max_cost_micros)
        .bind(&p.kind)
        .bind(&p.report_length)
        .bind(&p.report_tone)
        .fetch_optional(db)
        .await
}

/// `CreateResearchTask`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateResearchTaskParams {
    pub job_id: Uuid,
    pub run_id: Uuid,
    pub seq: i32,
    pub label: String,
    pub question: String,
}

/// CreateResearchTask.
pub async fn create_research_task<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateResearchTaskParams,
) -> sqlx::Result<Option<ResearchTask>> {
    sqlx::query_as(r#"INSERT INTO research_tasks (job_id, run_id, seq, label, question) VALUES ($1, $2, $3, $4, $5) RETURNING id, job_id, run_id, seq, label, question, findings"#)
        .bind(p.job_id)
        .bind(p.run_id)
        .bind(p.seq)
        .bind(&p.label)
        .bind(&p.question)
        .fetch_optional(db)
        .await
}

/// GetResearchJob.
pub async fn get_research_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone FROM research_jobs WHERE id = $1 AND chat_id = $2"#)
        .bind(id)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// ListResearchTasks: progress per researcher: what its run is doing, read from the run's events. Codex's web search opens pages itself and reports no separate fetches, so its searches count as sources read ('web_search' is its pre-rename name).
pub async fn list_research_tasks<'e>(
    db: impl PgExecutor<'e>,
    job_id: Uuid,
) -> sqlx::Result<Vec<ListResearchTasksRow>> {
    sqlx::query_as(r#"SELECT t.id, t.job_id, t.run_id, t.seq, t.label, t.question, t.findings, r.state AS run_state, r.cost_usd_micros,
  (SELECT count(*) FROM run_events e WHERE e.run_id = r.id AND e.type = 'tool_call'
    AND (e.payload->>'tool' IN ('WebFetch', 'web_search') OR (e.payload->>'tool' = 'WebSearch' AND r.harness = 'codex')))::int AS sources_read,
  coalesce((SELECT e.payload->'input'->>'url' FROM run_events e WHERE e.run_id = r.id AND e.type = 'tool_call' AND e.payload->>'tool' = 'WebFetch' ORDER BY e.seq DESC LIMIT 1), '')::text AS reading
FROM research_tasks t JOIN runs r ON r.id = t.run_id
WHERE t.job_id = $1 ORDER BY t.seq"#)
        .bind(job_id)
        .fetch_all(db)
        .await
}

/// LiveResearchJobsForChat.
pub async fn live_research_jobs_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ResearchJob>> {
    sqlx::query_as(r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone FROM research_jobs WHERE chat_id = $1 AND state IN ('running', 'finishing', 'ready', 'writing')"#)
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// LockResearchJob.
pub async fn lock_research_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone FROM research_jobs WHERE id = $1 FOR UPDATE"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// ResearchJobFetches: pages the job's researchers have opened, checked against the source limit.
pub async fn research_job_fetches<'e>(db: impl PgExecutor<'e>, job_id: Uuid) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM run_events e JOIN research_tasks t ON t.run_id = e.run_id
WHERE t.job_id = $1 AND e.type = 'tool_call' AND e.payload->>'tool' = 'WebFetch'"#,
    )
    .bind(job_id)
    .fetch_one(db)
    .await
}

/// ResearchJobForMessage.
pub async fn research_job_for_message<'e>(
    db: impl PgExecutor<'e>,
    message_id: Uuid,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone FROM research_jobs WHERE message_id = $1"#)
        .bind(message_id)
        .fetch_optional(db)
        .await
}

/// ResearchJobForRun.
pub async fn research_job_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"SELECT j.id, j.workspace_id, j.chat_id, j.user_id, j.message_id, j.title, j.state, j.max_sources, j.max_minutes, j.max_cost_micros, j.stop_reason, j.error, j.report_artifact_id, j.report, j.created_at, j.finished_at, j.kind, j.report_length, j.report_tone FROM research_jobs j JOIN research_tasks t ON t.job_id = j.id WHERE t.run_id = $1"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// ResearchTaskForRun.
pub async fn research_task_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<ResearchTask>> {
    sqlx::query_as(r#"SELECT id, job_id, run_id, seq, label, question, findings FROM research_tasks WHERE run_id = $1 FOR UPDATE"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// SetResearchJobReport.
pub async fn set_research_job_report<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    report: &serde_json::Value,
    report_artifact_id: Option<Uuid>,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"UPDATE research_jobs SET state = 'done', report = $2, report_artifact_id = $3, finished_at = now() WHERE id = $1 RETURNING id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone"#)
        .bind(id)
        .bind(report)
        .bind(report_artifact_id)
        .fetch_optional(db)
        .await
}

/// SetResearchJobState.
pub async fn set_research_job_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    stop_reason: &str,
    error: &str,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"UPDATE research_jobs SET state = $2, stop_reason = $3, error = $4,
  finished_at = CASE WHEN $2 IN ('done', 'stopped', 'failed') THEN now() ELSE finished_at END
WHERE id = $1 RETURNING id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone"#)
        .bind(id)
        .bind(state)
        .bind(stop_reason)
        .bind(error)
        .fetch_optional(db)
        .await
}

/// SetResearchTaskFindings.
pub async fn set_research_task_findings<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    findings: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE research_tasks SET findings = $2 WHERE id = $1"#)
        .bind(id)
        .bind(findings)
        .execute(db)
        .await
        .map(|_| ())
}

/// WritingResearchJobForChat.
pub async fn writing_research_job_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<ResearchJob>> {
    sqlx::query_as(r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state, max_sources, max_minutes, max_cost_micros, stop_reason, error, report_artifact_id, report, created_at, finished_at, kind, report_length, report_tone FROM research_jobs WHERE chat_id = $1 AND state = 'writing' ORDER BY created_at DESC LIMIT 1 FOR UPDATE"#)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

// @port:media

// @port:chatmisc
