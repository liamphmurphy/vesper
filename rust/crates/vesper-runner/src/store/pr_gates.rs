//! Port of the sqlc queries in `server/internal/store/queries/pr_gates.sql` the
//! runs and runner packages call.

use sqlx::PgExecutor;
use uuid::Uuid;

/// `SupersedePendingPRGateProposals` (`pr_gates.sql`).
pub async fn supersede_pending_pr_gate_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    target_persona_id: Option<Uuid>,
    target_space_id: Option<Uuid>,
    repository: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE pr_gate_proposals
SET state = 'superseded', decided_at = now()
WHERE chat_id = $1
  AND state = 'pending'
  AND target_persona_id IS NOT DISTINCT FROM $2::uuid
  AND target_space_id IS NOT DISTINCT FROM $3::uuid
  AND repository IS NOT DISTINCT FROM $4::text"#,
    )
    .bind(chat_id)
    .bind(target_persona_id)
    .bind(target_space_id)
    .bind(repository)
    .execute(db)
    .await?;
    Ok(())
}

/// `CountPendingPRGateProposals` (`pr_gates.sql`).
pub async fn count_pending_pr_gate_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM pr_gate_proposals WHERE chat_id = $1 AND state = 'pending'"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `CreatePRGateProposalParams`: the parameters of [`create_pr_gate_proposal`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreatePRGateProposalParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub proposed_by: Option<Uuid>,
    pub target_persona_id: Option<Uuid>,
    pub proposed_pr_gates: Option<serde_json::Value>,
    pub target_space_id: Option<Uuid>,
    pub proposed_space_pr_gates: Option<serde_json::Value>,
    pub repository: Option<String>,
    pub proposed_repo_cfg: Option<serde_json::Value>,
    pub proposed_gate_storage: Option<String>,
    pub summary: String,
}

/// `CreatePRGateProposal` (`pr_gates.sql`).
pub async fn create_pr_gate_proposal<'e>(
    db: impl PgExecutor<'e>,
    p: &CreatePRGateProposalParams,
) -> sqlx::Result<Option<super::models::PrGateProposal>> {
    sqlx::query_as(
        r#"INSERT INTO pr_gate_proposals (
  workspace_id, user_id, chat_id, run_id, proposed_by,
  target_persona_id, proposed_pr_gates, target_space_id, proposed_space_pr_gates,
  repository, proposed_repo_cfg, proposed_gate_storage, summary
)
VALUES (
  $1, $2, $3, $4, $5,
  $6, $7, $8, $9,
  $10, $11, $12, $13
)
RETURNING id, workspace_id, user_id, chat_id, run_id, proposed_by, target_persona_id, proposed_pr_gates, repository, proposed_repo_cfg, summary, state, created_at, decided_at, proposed_gate_storage, target_space_id, proposed_space_pr_gates"#,
    )
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.chat_id)
        .bind(p.run_id)
        .bind(p.proposed_by)
        .bind(p.target_persona_id)
        .bind(&p.proposed_pr_gates)
        .bind(p.target_space_id)
        .bind(&p.proposed_space_pr_gates)
        .bind(&p.repository)
        .bind(&p.proposed_repo_cfg)
        .bind(&p.proposed_gate_storage)
        .bind(&p.summary)
        .fetch_optional(db)
        .await
}

/// `ListPRGateProposals` (`pr_gates.sql`).
pub async fn list_pr_gate_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<super::models::PrGateProposal>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, proposed_by, target_persona_id, proposed_pr_gates, repository, proposed_repo_cfg, summary, state, created_at, decided_at, proposed_gate_storage, target_space_id, proposed_space_pr_gates FROM pr_gate_proposals WHERE chat_id = $1 ORDER BY created_at, id"#,
    )
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// `LockPRGateProposal` (`pr_gates.sql`).
pub async fn lock_pr_gate_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Option<super::models::PrGateProposal>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, proposed_by, target_persona_id, proposed_pr_gates, repository, proposed_repo_cfg, summary, state, created_at, decided_at, proposed_gate_storage, target_space_id, proposed_space_pr_gates FROM pr_gate_proposals WHERE id = $1 AND chat_id = $2 FOR UPDATE"#,
    )
        .bind(id)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// `DecidePRGateProposal` (`pr_gates.sql`).
pub async fn decide_pr_gate_proposal<'e>(
    db: impl PgExecutor<'e>,
    state: &str,
    id: Uuid,
) -> sqlx::Result<Option<super::models::PrGateProposal>> {
    sqlx::query_as(
        r#"UPDATE pr_gate_proposals
SET state = $1, decided_at = now()
WHERE id = $2
RETURNING id, workspace_id, user_id, chat_id, run_id, proposed_by, target_persona_id, proposed_pr_gates, repository, proposed_repo_cfg, summary, state, created_at, decided_at, proposed_gate_storage, target_space_id, proposed_space_pr_gates"#,
    )
        .bind(state)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// `ClaimNextPRGateJob` (`pr_gates.sql`): the run's oldest queued job,
/// marked running; `None` when there is none.
pub async fn claim_next_pr_gate_job<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<super::models::PrGateJob>> {
    sqlx::query_as(
        r#"WITH next_j AS (
  SELECT j.id FROM pr_gate_jobs j
  WHERE j.run_id = $1 AND j.status = 'queued'
  ORDER BY j.created_at, j.id
  FOR UPDATE OF j SKIP LOCKED
  LIMIT 1
)
UPDATE pr_gate_jobs j
SET status = 'running'
FROM next_j
WHERE j.id = next_j.id
RETURNING j.id, j.run_id, j.op, j.params, j.status, j.result, j.error, j.created_at, j.completed_at"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `CancelPendingPRGateJobsForRun` (`pr_gates.sql`).
pub async fn cancel_pending_pr_gate_jobs_for_run<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE pr_gate_jobs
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

/// `FailPRGateJob` (`pr_gates.sql`).
pub async fn fail_pr_gate_job<'e>(
    db: impl PgExecutor<'e>,
    error: &str,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE pr_gate_jobs
SET status = 'failed',
    error = $1,
    completed_at = now()
WHERE id = $2"#,
    )
    .bind(error)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `CompletePRGateJob` (`pr_gates.sql`).
pub async fn complete_pr_gate_job<'e>(
    db: impl PgExecutor<'e>,
    result: &serde_json::Value,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE pr_gate_jobs
SET status = 'completed',
    result = $1,
    completed_at = now()
WHERE id = $2"#,
    )
    .bind(result)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}
