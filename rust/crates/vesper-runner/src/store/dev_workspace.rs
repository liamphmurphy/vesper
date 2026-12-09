//! Port of the sqlc queries in `server/internal/store/queries/dev_workspace.sql`.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// The columns of a `dev_workspaces` row, in table order (sqlc's expansion of `*`).
const DEV_WORKSPACE_COLUMNS: &str = "workspace_id, user_id, enabled, nix_mode, repos, state, action, step, error, port, runner_id, stack, arch, updated_at, custom_zshrc, custom_tmux_conf, tmux_prefix, extra_packages, target_repo, target_branch, target_pr_number, custom_gitconfig";

/// The columns of a `dev_workspaces` row qualified with alias `d`.
const DEV_WORKSPACE_COLUMNS_D: &str = "d.workspace_id, d.user_id, d.enabled, d.nix_mode, d.repos, d.state, d.action, d.step, d.error, d.port, d.runner_id, d.stack, d.arch, d.updated_at, d.custom_zshrc, d.custom_tmux_conf, d.tmux_prefix, d.extra_packages, d.target_repo, d.target_branch, d.target_pr_number, d.custom_gitconfig";

/// A `dev_workspaces` row (Go `store.DevWorkspace`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DevWorkspace {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub enabled: bool,
    pub nix_mode: String,
    pub repos: serde_json::Value,
    pub state: String,
    pub action: Option<String>,
    pub step: Option<String>,
    pub error: Option<String>,
    pub port: Option<i32>,
    pub runner_id: Option<String>,
    pub stack: Option<String>,
    pub arch: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub custom_zshrc: Option<String>,
    pub custom_tmux_conf: Option<String>,
    pub tmux_prefix: String,
    pub extra_packages: serde_json::Value,
    pub target_repo: Option<String>,
    pub target_branch: Option<String>,
    pub target_pr_number: Option<i32>,
    pub custom_gitconfig: Option<String>,
}

/// `GetDevWorkspace` (`dev_workspace.sql`).
pub async fn get_dev_workspace<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Option<DevWorkspace>> {
    sqlx::query_as(&format!(
        "SELECT {DEV_WORKSPACE_COLUMNS} FROM dev_workspaces WHERE workspace_id = $1"
    ))
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// `UpsertDevWorkspace`'s parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct UpsertDevWorkspaceParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub enabled: bool,
    pub nix_mode: String,
    pub repos: serde_json::Value,
    pub extra_packages: serde_json::Value,
    pub custom_zshrc: Option<String>,
    pub custom_tmux_conf: Option<String>,
    pub custom_gitconfig: Option<String>,
    pub tmux_prefix: String,
    pub action: Option<String>,
}

/// `UpsertDevWorkspace` (`dev_workspace.sql`).
pub async fn upsert_dev_workspace<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertDevWorkspaceParams,
) -> sqlx::Result<Option<DevWorkspace>> {
    sqlx::query_as(&format!(
        r#"INSERT INTO dev_workspaces (workspace_id, user_id, enabled, nix_mode, repos, extra_packages, custom_zshrc, custom_tmux_conf, custom_gitconfig, tmux_prefix, action, state, error, updated_at)
VALUES (
  $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
  CASE WHEN $11::text IS NOT NULL THEN 'starting' ELSE 'stopped' END,
  NULL,
  now()
)
ON CONFLICT (workspace_id) DO UPDATE SET
  user_id = EXCLUDED.user_id,
  enabled = EXCLUDED.enabled,
  nix_mode = EXCLUDED.nix_mode,
  repos = EXCLUDED.repos,
  extra_packages = EXCLUDED.extra_packages,
  custom_zshrc = EXCLUDED.custom_zshrc,
  custom_tmux_conf = EXCLUDED.custom_tmux_conf,
  custom_gitconfig = EXCLUDED.custom_gitconfig,
  tmux_prefix = EXCLUDED.tmux_prefix,
  action = COALESCE($11, dev_workspaces.action),
  state = CASE WHEN $11::text IS NOT NULL THEN 'starting' ELSE dev_workspaces.state END,
  error = CASE WHEN $11::text IS NOT NULL THEN NULL ELSE dev_workspaces.error END,
  updated_at = now()
RETURNING {DEV_WORKSPACE_COLUMNS}"#
    ))
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.enabled)
    .bind(&p.nix_mode)
    .bind(&p.repos)
    .bind(&p.extra_packages)
    .bind(&p.custom_zshrc)
    .bind(&p.custom_tmux_conf)
    .bind(&p.custom_gitconfig)
    .bind(&p.tmux_prefix)
    .bind(&p.action)
    .fetch_optional(db)
    .await
}

/// `RequestDevWorkspaceAction` (`dev_workspace.sql`).
pub async fn request_dev_workspace_action<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    action: &str,
) -> sqlx::Result<Option<DevWorkspace>> {
    sqlx::query_as(&format!(
        r#"UPDATE dev_workspaces
SET action = $2,
    target_repo = NULL,
    target_branch = NULL,
    target_pr_number = NULL,
    state = 'starting',
    error = NULL,
    updated_at = now()
WHERE workspace_id = $1
RETURNING {DEV_WORKSPACE_COLUMNS}"#
    ))
    .bind(workspace_id)
    .bind(action)
    .fetch_optional(db)
    .await
}

/// `RequestDevWorkspaceOpenBranch`'s parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestDevWorkspaceOpenBranchParams {
    pub workspace_id: Uuid,
    pub target_repo: String,
    pub target_branch: String,
    pub target_pr_number: Option<i32>,
    pub step: String,
}

/// `RequestDevWorkspaceOpenBranch` (`dev_workspace.sql`).
pub async fn request_dev_workspace_open_branch<'e>(
    db: impl PgExecutor<'e>,
    p: &RequestDevWorkspaceOpenBranchParams,
) -> sqlx::Result<Option<DevWorkspace>> {
    sqlx::query_as(&format!(
        r#"UPDATE dev_workspaces
SET action = 'open_branch',
    target_repo = $2,
    target_branch = $3,
    target_pr_number = $4,
    state = 'starting',
    step = $5,
    error = NULL,
    updated_at = now()
WHERE workspace_id = $1
RETURNING {DEV_WORKSPACE_COLUMNS}"#
    ))
    .bind(p.workspace_id)
    .bind(&p.target_repo)
    .bind(&p.target_branch)
    .bind(p.target_pr_number)
    .bind(&p.step)
    .fetch_optional(db)
    .await
}

/// Result row of [`claim_dev_workspace_action`] (Go `store.ClaimDevWorkspaceActionRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ClaimDevWorkspaceActionRow {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub enabled: bool,
    pub nix_mode: String,
    pub repos: serde_json::Value,
    pub state: String,
    pub action: Option<String>,
    pub step: Option<String>,
    pub error: Option<String>,
    pub port: Option<i32>,
    pub runner_id: Option<String>,
    pub stack: Option<String>,
    pub arch: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub custom_zshrc: Option<String>,
    pub custom_tmux_conf: Option<String>,
    pub tmux_prefix: String,
    pub extra_packages: serde_json::Value,
    pub target_repo: Option<String>,
    pub target_branch: Option<String>,
    pub target_pr_number: Option<i32>,
    pub custom_gitconfig: Option<String>,
    pub claimed_action: Option<String>,
    pub claimed_repo: Option<String>,
    pub claimed_branch: Option<String>,
    pub claimed_pr_number: Option<i32>,
}

/// `ClaimDevWorkspaceAction` (`dev_workspace.sql`).
pub async fn claim_dev_workspace_action<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
    stack: Option<&str>,
) -> sqlx::Result<Option<ClaimDevWorkspaceActionRow>> {
    sqlx::query_as(&format!(
        r#"WITH target AS (
  SELECT workspace_id, action, target_repo, target_branch, target_pr_number FROM dev_workspaces
  WHERE action IS NOT NULL
  ORDER BY updated_at
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
UPDATE dev_workspaces d
SET action = NULL,
    target_repo = NULL,
    target_branch = NULL,
    target_pr_number = NULL,
    runner_id = $1,
    stack = $2,
    updated_at = now()
FROM target
WHERE d.workspace_id = target.workspace_id
RETURNING {DEV_WORKSPACE_COLUMNS_D},
  target.action AS claimed_action,
  target.target_repo AS claimed_repo,
  target.target_branch AS claimed_branch,
  target.target_pr_number AS claimed_pr_number"#
    ))
    .bind(runner_id)
    .bind(stack)
    .fetch_optional(db)
    .await
}

/// `UpdateDevWorkspaceState`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateDevWorkspaceStateParams {
    pub workspace_id: Uuid,
    pub state: String,
    pub step: Option<String>,
    pub error: Option<String>,
    pub port: Option<i32>,
    pub arch: Option<String>,
}

/// `UpdateDevWorkspaceState` (`dev_workspace.sql`).
pub async fn update_dev_workspace_state<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateDevWorkspaceStateParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE dev_workspaces
SET state = $2,
    step = $3,
    error = $4,
    port = $5,
    arch = COALESCE($6, arch),
    updated_at = now()
WHERE workspace_id = $1"#,
    )
    .bind(p.workspace_id)
    .bind(&p.state)
    .bind(&p.step)
    .bind(&p.error)
    .bind(p.port)
    .bind(&p.arch)
    .execute(db)
    .await?;
    Ok(())
}

/// `StopStackDevWorkspaces` (`dev_workspace.sql`).
pub async fn stop_stack_dev_workspaces<'e>(
    db: impl PgExecutor<'e>,
    stack: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE dev_workspaces
SET state = 'stopped',
    action = NULL,
    target_repo = NULL,
    target_branch = NULL,
    target_pr_number = NULL,
    step = NULL,
    port = NULL,
    runner_id = NULL,
    updated_at = now()
WHERE stack = $1
   OR (enabled = true AND state IN ('ready', 'starting'))"#,
    )
    .bind(stack)
    .execute(db)
    .await?;
    Ok(())
}
