//! Port of `server/internal/store/queries/subagent_jobs.sql` (sqlc's
//! `server/internal/store/subagent_jobs.sql.go`): the subagent job queue a
//! run's coordinator fills and drains.

use super::models::SubagentJob;
use chrono::SecondsFormat;
use serde_json::{Map, Value, json};
use sqlx::PgExecutor;
use uuid::Uuid;

/// Adds a subagent job's identity metadata to a `run_events` payload so
/// client activity folders attribute the event to the subagent's lane.
pub fn tag_subagent_event_payload(
    pl: &mut Map<String, Value>,
    job: &SubagentJob,
    model_override: Option<&str>,
) {
    pl.insert("subagent".into(), json!(true));
    pl.insert("subagent_id".into(), json!(job.id.to_string()));
    pl.insert("subagent_type".into(), json!(job.agent_type));
    if !job.role.is_empty() {
        pl.insert("subagent_role".into(), json!(job.role));
    }
    if !job.tier.is_empty() {
        pl.insert("subagent_tier".into(), json!(job.tier));
    }
    let effective_model = model_override
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .or_else(|| {
            let trimmed = job.model.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        });
    if let Some(model) = effective_model {
        pl.insert("subagent_model".into(), json!(model));
    }
    if !job.effort.is_empty() {
        pl.insert("subagent_effort".into(), json!(job.effort));
    }
    if let Some(batch_id) = job.batch_id {
        pl.insert("batch_id".into(), json!(batch_id.to_string()));
    }
}

/// Builds the base `lifecycle` `run_events` payload for a subagent state
/// transition (`subagent_queued`, `subagent_started`, `subagent_finished`).
pub fn subagent_lifecycle_payload(
    job: &SubagentJob,
    state: &str,
    model_override: Option<&str>,
) -> Map<String, Value> {
    let mut pl = Map::new();
    pl.insert("state".into(), json!(state));
    tag_subagent_event_payload(&mut pl, job, model_override);
    pl.insert(
        "created_at".into(),
        json!(job.created_at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    );
    if !job.reason.is_empty() {
        pl.insert("reason".into(), json!(job.reason));
    }
    if !job.requested_tier.is_empty() {
        pl.insert("requested_tier".into(), json!(job.requested_tier));
    }
    if job.isolated {
        pl.insert("isolated".into(), json!(true));
    }
    pl
}

/// How many of the run's jobs are running now, for the concurrency limit.
pub async fn count_running_subagent_jobs<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM subagent_jobs WHERE run_id = $1 AND status = 'running'",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
}

/// Revokes the policy-only token minted for one job (see
/// `runs::subagents::subagent_policy_token_label`).
pub async fn revoke_subagent_policy_token<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    label: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE agent_tokens SET revoked_at = now() \
         WHERE run_id = $1 AND kind = 'policy' AND label = $2 AND revoked_at IS NULL",
    )
    .bind(run_id)
    .bind(label)
    .execute(db)
    .await
    .map(|_| ())
}

/// Revokes every policy-only subagent token of a run (its turn ended).
pub async fn revoke_run_subagent_policy_tokens<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE agent_tokens SET revoked_at = now() \
         WHERE run_id = $1 AND kind = 'policy' AND label LIKE 'subagent %' \
           AND revoked_at IS NULL",
    )
    .bind(run_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// CancelPendingSubagentJobsForRun: cancels the run's queued and running jobs.
pub async fn cancel_pending_subagent_jobs_for_run<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
) -> sqlx::Result<()> {
    cancel_pending_subagent_jobs_returning(db, error, run_id)
        .await
        .map(|_| ())
}

/// Cancels the run's queued and running jobs and returns their ids.
pub async fn cancel_pending_subagent_jobs_returning<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        r#"UPDATE subagent_jobs
SET status = 'canceled',
    error = $1,
    completed_at = now()
WHERE run_id = $2 AND status IN ('queued', 'running')
RETURNING id"#,
    )
    .bind(error)
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// Ends every queued or running job of a run whose parent turn is over:
/// cancels them, revokes their policy tokens so a straggling harness can't
/// keep calling tools, and closes each job's activity lane with a
/// `subagent_finished` event. Returns how many jobs it cancelled.
pub async fn end_subagent_jobs_for_finished_turn(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    reason: &str,
) -> sqlx::Result<usize> {
    let canceled = cancel_pending_subagent_jobs_returning(pool, reason, run_id).await?;
    revoke_run_subagent_policy_tokens(pool, run_id).await?;
    for id in &canceled {
        let Ok(Some(job)) = get_subagent_job(pool, *id).await else {
            continue;
        };
        let mut pl = subagent_lifecycle_payload(&job, "subagent_finished", None);
        pl.insert("status".into(), json!("canceled"));
        pl.insert("error".into(), json!(reason));
        if let Some(ended_at) = job.completed_at {
            pl.insert(
                "ended_at".into(),
                json!(ended_at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            );
        }
        let _ = super::runs::add_run_event(pool, run_id, "lifecycle", &Value::Object(pl)).await;
    }
    Ok(canceled.len())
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
