//! The parts of the vm_deps queries the runner calls, plus the
//! constructors its tests need.
//!
//! Dynamic microVM dependency and capability requests, chat grants, workspace
//! nixpkgs pinning/toolbox, and runner cache maintenance jobs.

use super::models::VmDependencyRequest;
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// The columns of a `vm_dependency_requests` row (sqlc's expansion of `*`).
const VM_DEP_COLUMNS: &str = "id, workspace_id, user_id, chat_id, run_id, persona_id, kind, packages, capability, flake_ref, repo_key, reason, state, decision_scope, progress, created_at, decided_at, completed_at, space_id, remove_packages, replace_packages, resource_overrides";

/// The columns of a `runner_cache_jobs` row.
const CACHE_JOB_COLUMNS: &str =
    "id, workspace_id, op, target, flake_ref, status, result, error, created_at, completed_at";

/// A `runner_cache_jobs` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunnerCacheJob {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub op: String,
    pub target: String,
    pub flake_ref: String,
    pub status: String,
    pub result: serde_json::Value,
    pub error: String,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// A `chat_vm_grants` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatVmGrant {
    pub chat_id: Uuid,
    pub kind: String,
    pub value: String,
    pub scope: String,
    pub granted_at: DateTime<Utc>,
}

/// sqlc's `ListWorkspacesVMDepsConfigRow`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct WorkspaceVmDepsConfigRow {
    pub id: Uuid,
    pub vm_deps_config: serde_json::Value,
}

/// GetWorkspaceVMDepsConfig.
pub async fn get_workspace_vm_deps_config<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<serde_json::Value>> {
    sqlx::query_scalar("SELECT vm_deps_config FROM workspaces WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// ListWorkspacesVMDepsConfig: every workspace's config, oldest first.
pub async fn list_workspaces_vm_deps_config<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<WorkspaceVmDepsConfigRow>> {
    sqlx::query_as("SELECT id, vm_deps_config FROM workspaces ORDER BY created_at ASC")
        .fetch_all(db)
        .await
}

/// SetWorkspaceVMDepsConfig.
pub async fn set_workspace_vm_deps_config<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    vm_deps_config: &serde_json::Value,
) -> sqlx::Result<Option<serde_json::Value>> {
    sqlx::query_scalar(
        "UPDATE workspaces
SET vm_deps_config = $1::jsonb, updated_at = now()
WHERE id = $2
RETURNING vm_deps_config",
    )
    .bind(vm_deps_config)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// CreateVMDependencyRequest's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateVmDependencyRequestParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub kind: String,
    pub packages: Vec<String>,
    pub remove_packages: Vec<String>,
    pub replace_packages: bool,
    pub capability: String,
    pub flake_ref: String,
    pub repo_key: String,
    pub reason: String,
    pub state: String,
    pub decision_scope: String,
    pub progress: Option<serde_json::Value>,
    pub resource_overrides: Option<serde_json::Value>,
}

/// CreateVMDependencyRequest.
pub async fn create_vm_dependency_request<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateVmDependencyRequestParams,
) -> sqlx::Result<VmDependencyRequest> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO vm_dependency_requests (
  workspace_id, user_id, chat_id, run_id, persona_id, space_id,
  kind, packages, remove_packages, replace_packages, capability, flake_ref, repo_key, reason,
  state, decision_scope, progress, resource_overrides, decided_at
)
VALUES (
  $1, $2, $3, $4, $5, $6,
  $7, COALESCE($8::text[], '{{}}'), COALESCE($9::text[], '{{}}'), $10, $11, $12, $13, $14,
  $15, $16, COALESCE($17::jsonb, '{{}}'::jsonb), COALESCE($18::jsonb, '{{}}'::jsonb),
  CASE WHEN $15 <> 'pending' THEN now() ELSE NULL END
)
RETURNING {VM_DEP_COLUMNS}"
    )))
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.persona_id)
    .bind(p.space_id)
    .bind(&p.kind)
    .bind(&p.packages)
    .bind(&p.remove_packages)
    .bind(p.replace_packages)
    .bind(&p.capability)
    .bind(&p.flake_ref)
    .bind(&p.repo_key)
    .bind(&p.reason)
    .bind(&p.state)
    .bind(&p.decision_scope)
    .bind(&p.progress)
    .bind(&p.resource_overrides)
    .fetch_one(db)
    .await
}

/// GetVMDependencyRequest.
pub async fn get_vm_dependency_request<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<VmDependencyRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VM_DEP_COLUMNS} FROM vm_dependency_requests WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// ClaimApprovedVMDependencyRequest: moves the oldest approved request to
/// `installing` and returns it.
pub async fn claim_approved_vm_dependency_request<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Option<VmDependencyRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE vm_dependency_requests
SET state = 'installing'
WHERE id = (
  SELECT id FROM vm_dependency_requests
  WHERE state = 'approved'
  ORDER BY created_at, id
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
RETURNING {VM_DEP_COLUMNS}"
    )))
    .fetch_optional(db)
    .await
}

/// UpdateVMDependencyRequestProgress.
pub async fn update_vm_dependency_request_progress<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    progress: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE vm_dependency_requests SET progress = $1::jsonb WHERE id = $2")
        .bind(progress)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// FinishVMDependencyRequest.
pub async fn finish_vm_dependency_request<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    progress: &serde_json::Value,
) -> sqlx::Result<Option<VmDependencyRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE vm_dependency_requests
SET state = $2, progress = $3::jsonb, completed_at = now()
WHERE id = $1
RETURNING {VM_DEP_COLUMNS}"
    )))
    .bind(id)
    .bind(state)
    .bind(progress)
    .fetch_optional(db)
    .await
}

/// UpsertChatVMGrant.
pub async fn upsert_chat_vm_grant<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    kind: &str,
    value: &str,
    scope: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO chat_vm_grants (chat_id, kind, value, scope)
VALUES ($1, $2, $3, $4)
ON CONFLICT (chat_id, kind, value) DO UPDATE
SET scope = EXCLUDED.scope, granted_at = now()",
    )
    .bind(chat_id)
    .bind(kind)
    .bind(value)
    .bind(scope)
    .execute(db)
    .await?;
    Ok(())
}

/// ListChatVMGrants.
pub async fn list_chat_vm_grants<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ChatVmGrant>> {
    sqlx::query_as(
        "SELECT chat_id, kind, value, scope, granted_at FROM chat_vm_grants
WHERE chat_id = $1
ORDER BY kind, value",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// HasChatVMGrant.
pub async fn has_chat_vm_grant<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    kind: &str,
    value: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
  SELECT 1 FROM chat_vm_grants
  WHERE chat_id = $1 AND kind = $2 AND value = $3
)::bool",
    )
    .bind(chat_id)
    .bind(kind)
    .bind(value)
    .fetch_one(db)
    .await
}

/// CreateRunnerCacheJob.
pub async fn create_runner_cache_job<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    op: &str,
    target: &str,
    flake_ref: &str,
) -> sqlx::Result<RunnerCacheJob> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO runner_cache_jobs (workspace_id, op, target, flake_ref)
VALUES ($1, $2, $3, $4)
RETURNING {CACHE_JOB_COLUMNS}"
    )))
    .bind(workspace_id)
    .bind(op)
    .bind(target)
    .bind(flake_ref)
    .fetch_one(db)
    .await
}

/// ClaimRunnerCacheJob: moves the oldest queued job to `running` and returns
/// it.
pub async fn claim_runner_cache_job<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Option<RunnerCacheJob>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_cache_jobs
SET status = 'running'
WHERE id = (
  SELECT id FROM runner_cache_jobs
  WHERE status = 'queued'
  ORDER BY created_at, id
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
RETURNING {CACHE_JOB_COLUMNS}"
    )))
    .fetch_optional(db)
    .await
}

/// FinishRunnerCacheJob.
pub async fn finish_runner_cache_job<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    status: &str,
    result: &serde_json::Value,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runner_cache_jobs
SET status = $2, result = $3::jsonb, error = $4, completed_at = now()
WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(result)
    .bind(error)
    .execute(db)
    .await?;
    Ok(())
}

/// ListRecentRunnerCacheJobs.
pub async fn list_recent_runner_cache_jobs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<RunnerCacheJob>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CACHE_JOB_COLUMNS} FROM runner_cache_jobs
WHERE workspace_id = $1
ORDER BY created_at DESC, id DESC
LIMIT 12"
    )))
    .bind(workspace_id)
    .fetch_all(db)
    .await
}
