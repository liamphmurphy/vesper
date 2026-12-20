//! Queries for per-chat execution backends: a chat's and its space's
//! settings, host runner nodes, and personas' proposals to switch a chat to
//! host (`execution_backend_proposals`).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;
use vesper_db::models::RunnerNode;

const RUNNER_NODE_COLUMNS: &str = "id, labels, workspace_id, name, hostname, os, arch, backends, \
     capabilities, slot_limit, active_slots, power_state, ac_only, state, tailscale_addrs, \
     disk_stats, sandbox_kind, resource_stats, version, token_hash, enrolled_at, last_heartbeat_at, revoked_at";

/// SQL predicate: the `runner_nodes` row aliased `n` is host-class.
const NODE_IS_HOST: &str =
    "EXISTS (SELECT 1 FROM unnest(n.backends) b WHERE lower(btrim(b)) = 'host')";

/// A chat's and its space's execution settings.
#[derive(Debug, Clone, PartialEq, Default, sqlx::FromRow)]
pub struct ChatExecutionSettings {
    pub chat_id: Uuid,
    pub backend_override: Option<String>,
    pub chat_host_node_id: Option<String>,
    pub chat_host_approval_mode: Option<String>,
    pub space_id: Option<Uuid>,
    pub space_name: Option<String>,
    pub space_default_backend: Option<String>,
    pub space_host_node_id: Option<String>,
    pub space_host_locked: Option<bool>,
    pub space_host_approval_mode: Option<String>,
}

const SETTINGS_SELECT: &str = "SELECT c.id AS chat_id, c.backend_override, \
       c.host_node_id AS chat_host_node_id, c.host_approval_mode AS chat_host_approval_mode, \
       s.id AS space_id, s.name AS space_name, s.default_backend AS space_default_backend, \
       s.host_node_id AS space_host_node_id, s.host_locked AS space_host_locked, \
       s.host_approval_mode AS space_host_approval_mode \
     FROM chat_sessions c LEFT JOIN chat_spaces s ON s.id = c.space_id";

/// The execution settings of one chat.
pub async fn chat_execution_settings<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<ChatExecutionSettings>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SETTINGS_SELECT} WHERE c.id = $1"
    )))
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// The execution settings of several chats in a workspace.
pub async fn chats_execution_settings<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    chat_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatExecutionSettings>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SETTINGS_SELECT} WHERE c.workspace_id = $1 AND c.id = ANY($2::uuid[])"
    )))
    .bind(workspace_id)
    .bind(chat_ids)
    .fetch_all(db)
    .await
}

/// The workspace's host-class runner nodes that aren't revoked, by name.
pub async fn list_host_nodes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes n \
         WHERE n.workspace_id = $1 AND n.revoked_at IS NULL AND {NODE_IS_HOST} \
         ORDER BY n.name, n.id"
    )))
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// A runner node of the workspace, revoked or not.
pub async fn get_workspace_node<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    node_id: &str,
) -> sqlx::Result<Option<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes n WHERE n.workspace_id = $1 AND n.id = $2"
    )))
    .bind(workspace_id)
    .bind(node_id)
    .fetch_optional(db)
    .await
}

/// Sets a chat's backend override, host machine and approval mode as given
/// (each `None` stores NULL) and bumps its revision.
pub async fn set_chat_execution<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    backend_override: Option<&str>,
    host_node_id: Option<&str>,
    host_approval_mode: Option<&str>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE chat_sessions SET backend_override = $2, host_node_id = $3, host_approval_mode = $4, \
         revision = revision + 1, updated_at = now() WHERE id = $1",
    )
    .bind(chat_id)
    .bind(backend_override)
    .bind(host_node_id)
    .bind(host_approval_mode)
    .execute(db)
    .await?
    .rows_affected())
}

/// Sets only a chat's host approval mode (`prompt` or `yolo`) and bumps
/// its revision: "Allow all in this chat" on a host approval card.
pub async fn set_chat_host_approval_mode<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    host_approval_mode: &str,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE chat_sessions SET host_approval_mode = $2, revision = revision + 1, updated_at = now() \
         WHERE id = $1",
    )
    .bind(chat_id)
    .bind(host_approval_mode)
    .execute(db)
    .await?
    .rows_affected())
}

/// Locks and returns the chat's other live host tool cards still waiting
/// for the person, except those that need `sudo` (which always ask):
/// what "Allow all in this chat" approves along with the card clicked.
pub async fn lock_pending_host_cards_in_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    live_risk: &str,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT a.id FROM approval_requests a JOIN runs r ON r.id = a.run_id \
         WHERE a.chat_id = $1 AND a.state = 'pending' AND a.risk_summary = $2 \
           AND a.action_summary NOT LIKE 'Needs your admin password: %' \
           AND lower(btrim(coalesce(r.resolved_spec->'harness_options'->>'isolation', ''))) IN ('host', 'contained') \
         ORDER BY a.created_at FOR UPDATE OF a",
    )
    .bind(chat_id)
    .bind(live_risk)
    .fetch_all(db)
    .await
}

/// Moves every chat in the space that was switched to host or contained back to
/// following the (now locked, so microVM) space.
pub async fn clear_space_host_overrides<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE chat_sessions SET backend_override = NULL, revision = revision + 1, updated_at = now() \
         WHERE space_id = $1 AND backend_override IN ('host', 'contained')",
    )
    .bind(space_id)
    .execute(db)
    .await?
    .rows_affected())
}

/// The chat's host tool allowlist.
pub async fn chat_host_tool_allows<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<serde_json::Value>> {
    sqlx::query_scalar("SELECT host_tool_allows FROM chat_sessions WHERE id = $1")
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// Replaces the chat's host tool allowlist.
pub async fn set_chat_host_tool_allows<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    allows: &serde_json::Value,
) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("UPDATE chat_sessions SET host_tool_allows = $2::jsonb WHERE id = $1")
            .bind(chat_id)
            .bind(allows)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// Distinct runs of the chat's messages that ran on the person's machine,
/// with their isolation (`host` or `contained`).
pub async fn chat_host_runs<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "SELECT DISTINCT r.id, \
                lower(btrim(coalesce(r.resolved_spec->'harness_options'->>'isolation', ''))) AS iso \
         FROM chat_messages m JOIN runs r ON r.id = m.run_id \
         WHERE m.session_id = $1 \
           AND lower(btrim(coalesce(r.resolved_spec->'harness_options'->>'isolation', ''))) IN ('host', 'contained') \
         ORDER BY r.id",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// The oldest pending turn of a run: (turn id, started_at, input_message).
pub async fn pending_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<(Uuid, DateTime<Utc>, String)>> {
    sqlx::query_as(
        "SELECT id, started_at, input_message FROM run_turns \
         WHERE run_id = $1 AND status = 'pending' ORDER BY seq LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// Ends a turn still waiting for its host machine because the chat moves to
/// a microVM (exit 143, like a cancel). Returns whether it was still pending.
pub async fn end_pending_turn_for_backend_move<'e>(
    db: impl PgExecutor<'e>,
    turn_id: Uuid,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "UPDATE run_turns SET status = 'done', ended_at = now(), exit_code = 143 \
         WHERE id = $1 AND status = 'pending'",
    )
    .bind(turn_id)
    .execute(db)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Whether any of the run's turns finished (or started running).
pub async fn run_has_executed<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM run_turns WHERE run_id = $1 AND status <> 'pending')",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
}

/// The backend and override of each chat in the workspace (chats it can't
/// see are left out). A locked space is always microVM.
pub async fn chat_execution_backends<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    chat_ids: &[Uuid],
) -> sqlx::Result<HashMap<Uuid, (String, Option<String>)>> {
    let rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT c.id, \
           CASE WHEN coalesce(s.host_locked, false) THEN 'microvm' \
                ELSE coalesce(c.backend_override, s.default_backend, 'microvm') END, \
           c.backend_override \
         FROM chat_sessions c LEFT JOIN chat_spaces s ON s.id = c.space_id \
         WHERE c.workspace_id = $1 AND c.id = ANY($2::uuid[])",
    )
    .bind(workspace_id)
    .bind(chat_ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(id, b, o)| (id, (b, o))).collect())
}

/// An `execution_backend_proposals` row.
pub use vesper_db::models::ExecutionBackendProposal;

const PROPOSAL_COLUMNS: &str = "id, workspace_id, user_id, chat_id, run_id, proposed_by, backend, \
     host_node_id, reason, approval_mode, state, created_at, decided_at";

/// Parameters of [`create_execution_backend_proposal`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateExecutionBackendProposalParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub proposed_by: Option<Uuid>,
    /// `host` or `contained`.
    pub backend: String,
    pub host_node_id: Option<String>,
    pub reason: String,
    pub approval_mode: String,
}

/// Records a pending proposal to run the chat on host or contained.
pub async fn create_execution_backend_proposal<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateExecutionBackendProposalParams,
) -> sqlx::Result<ExecutionBackendProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO execution_backend_proposals \
           (workspace_id, user_id, chat_id, run_id, proposed_by, backend, host_node_id, reason, approval_mode) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(arg.workspace_id)
    .bind(arg.user_id)
    .bind(arg.chat_id)
    .bind(arg.run_id)
    .bind(arg.proposed_by)
    .bind(&arg.backend)
    .bind(&arg.host_node_id)
    .bind(&arg.reason)
    .bind(&arg.approval_mode)
    .fetch_one(db)
    .await
}

/// Marks the chat's pending proposals superseded.
pub async fn supersede_pending_execution_backend_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE execution_backend_proposals SET state = 'superseded', decided_at = now() \
         WHERE chat_id = $1 AND state = 'pending'",
    )
    .bind(chat_id)
    .execute(db)
    .await?
    .rows_affected())
}

/// How many proposals wait in the chat.
pub async fn count_pending_execution_backend_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM execution_backend_proposals WHERE chat_id = $1 AND state = 'pending'",
    )
    .bind(chat_id)
    .fetch_one(db)
    .await
}

/// The chat's proposals, oldest first.
pub async fn list_execution_backend_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ExecutionBackendProposal>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS} FROM execution_backend_proposals \
         WHERE chat_id = $1 ORDER BY created_at, id"
    )))
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// Locks one of the chat's proposals.
pub async fn lock_execution_backend_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Option<ExecutionBackendProposal>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS} FROM execution_backend_proposals \
         WHERE id = $1 AND chat_id = $2 FOR UPDATE"
    )))
    .bind(id)
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// Records the person's decision.
pub async fn decide_execution_backend_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    approval_mode: Option<&str>,
) -> sqlx::Result<ExecutionBackendProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE execution_backend_proposals \
         SET state = $2, approval_mode = coalesce($3, approval_mode), decided_at = now() \
         WHERE id = $1 RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(id)
    .bind(state)
    .bind(approval_mode)
    .fetch_one(db)
    .await
}
