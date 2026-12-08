//! Port of `server/internal/store/queries/subagent_jobs.sql` (sqlc's
//! `server/internal/store/subagent_jobs.sql.go`): the subagent job queue a
//! run's coordinator fills and drains.

use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::SubagentJob;

/// CancelPendingSubagentJobsForRun: cancels the run's queued and running jobs.
pub async fn cancel_pending_subagent_jobs_for_run<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE subagent_jobs
SET status = 'canceled',
    error = $1,
    completed_at = now()
WHERE run_id = $2 AND status IN ('queued', 'running')"#,
    )
    .bind(error)
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}

/// ClaimNextSubagentJob: the run's oldest queued job, now running (`None`
/// when none is queued or every queued one is locked).
pub async fn claim_next_subagent_job<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<SubagentJob>> {
    sqlx::query_as(r#"WITH next_job AS (
  SELECT sj.id FROM subagent_jobs sj
  WHERE sj.run_id = $1 AND sj.status = 'queued'
  ORDER BY sj.created_at, sj.id
  FOR UPDATE OF sj SKIP LOCKED
  LIMIT 1
)
UPDATE subagent_jobs j
SET status = 'running', started_at = now()
FROM next_job
WHERE j.id = next_job.id
RETURNING j.id, j.run_id, j.agent_type, j.role, j.prompt, j.status, j.result_text, j.error, j.input_tokens, j.output_tokens, j.cached_tokens, j.cost_usd, j.tool_calls, j.created_at, j.started_at, j.completed_at, j.tier, j.model, j.effort, j.requested_tier, j.reason, j.batch_id, j.isolated, j.merge_status, j.files_changed, j.lines_added, j.lines_removed, j.conflict_files, j.diff_patch"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// CompleteSubagentJob's parameters.
#[derive(Debug, Clone, Default)]
pub struct CompleteSubagentJobParams {
    pub result_text: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_usd: Option<f64>,
    pub tool_calls: i32,
    pub id: Uuid,
}

/// CompleteSubagentJob: records a job's result and usage.
pub async fn complete_subagent_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CompleteSubagentJobParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE subagent_jobs
SET status = 'completed',
    result_text = $1,
    input_tokens = $2,
    output_tokens = $3,
    cached_tokens = $4,
    cost_usd = $5,
    tool_calls = $6,
    completed_at = now()
WHERE id = $7"#,
    )
    .bind(&p.result_text)
    .bind(p.input_tokens)
    .bind(p.output_tokens)
    .bind(p.cached_tokens)
    .bind(p.cost_usd)
    .bind(p.tool_calls)
    .bind(p.id)
    .execute(db)
    .await?;
    Ok(())
}

/// CreateSubagentJob's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateSubagentJobParams {
    pub run_id: Uuid,
    pub agent_type: String,
    pub role: String,
    pub prompt: String,
    pub tier: String,
    pub model: String,
    pub effort: String,
    pub requested_tier: String,
    pub reason: String,
    pub batch_id: Option<Uuid>,
    pub isolated: bool,
}

/// CreateSubagentJob: queues a job.
pub async fn create_subagent_job<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateSubagentJobParams,
) -> sqlx::Result<Option<SubagentJob>> {
    sqlx::query_as(r#"INSERT INTO subagent_jobs (run_id, agent_type, role, prompt, tier, model, effort, requested_tier, reason, batch_id, isolated)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING id, run_id, agent_type, role, prompt, status, result_text, error, input_tokens, output_tokens, cached_tokens, cost_usd, tool_calls, created_at, started_at, completed_at, tier, model, effort, requested_tier, reason, batch_id, isolated, merge_status, files_changed, lines_added, lines_removed, conflict_files, diff_patch"#)
        .bind(p.run_id)
        .bind(&p.agent_type)
        .bind(&p.role)
        .bind(&p.prompt)
        .bind(&p.tier)
        .bind(&p.model)
        .bind(&p.effort)
        .bind(&p.requested_tier)
        .bind(&p.reason)
        .bind(p.batch_id)
        .bind(p.isolated)
        .fetch_optional(db)
        .await
}

/// FailSubagentJob's parameters.
#[derive(Debug, Clone, Default)]
pub struct FailSubagentJobParams {
    pub error: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost_usd: Option<f64>,
    pub tool_calls: i32,
    pub id: Uuid,
}

/// FailSubagentJob: records a job's error and usage.
pub async fn fail_subagent_job<'e>(
    db: impl PgExecutor<'e>,
    p: &FailSubagentJobParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE subagent_jobs
SET status = 'failed',
    error = $1,
    input_tokens = $2,
    output_tokens = $3,
    cached_tokens = $4,
    cost_usd = $5,
    tool_calls = $6,
    completed_at = now()
WHERE id = $7"#,
    )
    .bind(&p.error)
    .bind(p.input_tokens)
    .bind(p.output_tokens)
    .bind(p.cached_tokens)
    .bind(p.cost_usd)
    .bind(p.tool_calls)
    .bind(p.id)
    .execute(db)
    .await?;
    Ok(())
}

/// GetSubagentJob: one job by id.
pub async fn get_subagent_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<SubagentJob>> {
    sqlx::query_as(r#"SELECT id, run_id, agent_type, role, prompt, status, result_text, error, input_tokens, output_tokens, cached_tokens, cost_usd, tool_calls, created_at, started_at, completed_at, tier, model, effort, requested_tier, reason, batch_id, isolated, merge_status, files_changed, lines_added, lines_removed, conflict_files, diff_patch FROM subagent_jobs WHERE id = $1"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// ListSubagentJobsForRun: a run's jobs, oldest first.
pub async fn list_subagent_jobs_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<SubagentJob>> {
    sqlx::query_as(r#"SELECT id, run_id, agent_type, role, prompt, status, result_text, error, input_tokens, output_tokens, cached_tokens, cost_usd, tool_calls, created_at, started_at, completed_at, tier, model, effort, requested_tier, reason, batch_id, isolated, merge_status, files_changed, lines_added, lines_removed, conflict_files, diff_patch FROM subagent_jobs WHERE run_id = $1 ORDER BY created_at, id"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// SetSubagentJobWorktreeResult's parameters.
#[derive(Debug, Clone, Default)]
pub struct SetSubagentJobWorktreeResultParams {
    pub merge_status: String,
    pub files_changed: i32,
    pub lines_added: i32,
    pub lines_removed: i32,
    /// jsonb.
    pub conflict_files: serde_json::Value,
    pub diff_patch: String,
    pub id: Uuid,
}

/// SetSubagentJobWorktreeResult: records how an isolated job's worktree merged.
pub async fn set_subagent_job_worktree_result<'e>(
    db: impl PgExecutor<'e>,
    p: &SetSubagentJobWorktreeResultParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE subagent_jobs
SET merge_status = $1,
    files_changed = $2,
    lines_added = $3,
    lines_removed = $4,
    conflict_files = $5,
    diff_patch = $6
WHERE id = $7"#,
    )
    .bind(&p.merge_status)
    .bind(p.files_changed)
    .bind(p.lines_added)
    .bind(p.lines_removed)
    .bind(&p.conflict_files)
    .bind(&p.diff_patch)
    .bind(p.id)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "subagent_jobs_tests.rs"]
mod tests;

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc
