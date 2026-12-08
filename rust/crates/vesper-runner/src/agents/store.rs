//! The sqlc queries `server/internal/agents` calls, from
//! `server/internal/store/queries/{agents,catalog,chat,credentials}.sql`,
//! with Go's `store.Agent`, `store.AgentDefinitionVersion` and
//! `store.AgentToken` rows. They are public so later ports (runs, the runner,
//! MCP auth) reuse them.
//!
//! Each query takes any Postgres executor (`&PgPool`, `&mut *tx`). sqlc's
//! `:one` "no rows" is `Ok(None)` here.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// An `agents` row (Go's `store.Agent`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Agent {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub handle: String,
    pub color_index: i32,
    pub role: String,
    pub specialty: String,
    pub model: String,
    pub status: String,
    pub max_concurrency: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub current_definition_version_id: Option<Uuid>,
    pub kind: String,
    pub archived_at: Option<DateTime<Utc>>,
}

/// An `agent_definition_versions` row (Go's `store.AgentDefinitionVersion`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct AgentDefinitionVersion {
    pub id: Uuid,
    pub agent_id: Uuid,
    pub version: i32,
    /// jsonb: an `agentdef.Spec`.
    pub spec: serde_json::Value,
    pub note: String,
    pub created_by_user_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// An `agent_tokens` row (Go's `store.AgentToken`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AgentToken {
    pub id: Uuid,
    pub agent_id: Uuid,
    pub token_hash: Vec<u8>,
    pub prefix: String,
    pub kind: String,
    pub label: String,
    pub run_id: Option<Uuid>,
    pub created_by_user_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// AssistantAgent (`chat.sql`): the workspace's Personal Assistant, the
/// agent every chat runs as.
pub async fn assistant_agent<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as("SELECT * FROM agents WHERE workspace_id = $1 AND kind = 'assistant'")
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// DefaultChatAgent (`chat.sql`): the oldest main agent, ties broken by name
/// then id so the choice is deterministic.
pub async fn default_chat_agent<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as(
        "SELECT * FROM agents WHERE workspace_id = $1 AND kind = 'main' AND archived_at IS NULL ORDER BY created_at, name, id LIMIT 1",
    )
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// CreateAssistantAgent's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateAssistantAgentParams {
    pub workspace_id: Uuid,
    pub name: String,
    pub handle: String,
    pub color_index: i32,
    pub role: String,
    pub specialty: String,
    pub model: String,
}

/// CreateAssistantAgent (`chat.sql`): no row when a concurrent call already
/// made it (or the handle is taken).
pub async fn create_assistant_agent<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateAssistantAgentParams,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as(
        "INSERT INTO agents (workspace_id, name, handle, color_index, role, specialty, model, status, kind)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'idle', 'assistant')
         ON CONFLICT DO NOTHING RETURNING *",
    )
    .bind(p.workspace_id)
    .bind(&p.name)
    .bind(&p.handle)
    .bind(p.color_index)
    .bind(&p.role)
    .bind(&p.specialty)
    .bind(&p.model)
    .fetch_optional(db)
    .await
}

/// CreateAgent's parameters (`catalog.sql`).
#[derive(Debug, Clone, Default)]
pub struct CreateAgentParams {
    pub workspace_id: Uuid,
    pub name: String,
    pub handle: String,
    pub color_index: i32,
    pub role: String,
    pub specialty: String,
    pub model: String,
    pub status: String,
    /// `None` is `main`.
    pub kind: Option<String>,
}

/// CreateAgent (`catalog.sql`).
pub async fn create_agent<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateAgentParams,
) -> sqlx::Result<Agent> {
    sqlx::query_as(
        "INSERT INTO agents (workspace_id, name, handle, color_index, role, specialty, model, status, kind)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, coalesce($9, 'main')) RETURNING *",
    )
    .bind(p.workspace_id)
    .bind(&p.name)
    .bind(&p.handle)
    .bind(p.color_index)
    .bind(&p.role)
    .bind(&p.specialty)
    .bind(&p.model)
    .bind(&p.status)
    .bind(&p.kind)
    .fetch_one(db)
    .await
}

/// ListAgents (`catalog.sql`): the roster of agents that work on tickets;
/// the Personal Assistant isn't one.
pub async fn list_agents<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<Agent>> {
    sqlx::query_as(
        "SELECT * FROM agents WHERE workspace_id = $1 AND archived_at IS NULL AND kind <> 'assistant' ORDER BY color_index, name",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// ListAllAgents (`catalog.sql`): includes archived agents, for naming them
/// in history.
pub async fn list_all_agents<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<Agent>> {
    sqlx::query_as("SELECT * FROM agents WHERE workspace_id = $1 ORDER BY color_index, name")
        .bind(workspace_id)
        .fetch_all(db)
        .await
}

/// GetAgentByHandle.
pub async fn get_agent_by_handle<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    handle: &str,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as(
        "SELECT * FROM agents WHERE workspace_id = $1 AND handle = $2 AND archived_at IS NULL",
    )
    .bind(workspace_id)
    .bind(handle)
    .fetch_optional(db)
    .await
}

/// AgentHandleTaken.
pub async fn agent_handle_taken<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    handle: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM agents WHERE workspace_id = $1 AND handle = $2 AND archived_at IS NULL)::bool",
    )
    .bind(workspace_id)
    .bind(handle)
    .fetch_one(db)
    .await
}

/// LockAgentByHandle.
pub async fn lock_agent_by_handle<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    handle: &str,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as(
        "SELECT * FROM agents WHERE workspace_id = $1 AND handle = $2 AND archived_at IS NULL FOR UPDATE",
    )
    .bind(workspace_id)
    .bind(handle)
    .fetch_optional(db)
    .await
}

/// CreateDefinitionVersion: the next version number for the agent;
/// `created_at` backdates it (seeding only).
pub async fn create_definition_version<'e>(
    db: impl PgExecutor<'e>,
    agent_id: Uuid,
    spec: &serde_json::Value,
    note: &str,
    created_by_user_id: Option<Uuid>,
    created_at: Option<DateTime<Utc>>,
) -> sqlx::Result<AgentDefinitionVersion> {
    sqlx::query_as(
        "INSERT INTO agent_definition_versions (agent_id, version, spec, note, created_by_user_id, created_at)
         VALUES ($1, (SELECT coalesce(max(version), 0) + 1 FROM agent_definition_versions WHERE agent_id = $1), $2, $3, $4,
                 coalesce($5::timestamptz, now()))
         RETURNING *",
    )
    .bind(agent_id)
    .bind(spec)
    .bind(note)
    .bind(created_by_user_id)
    .bind(created_at)
    .fetch_one(db)
    .await
}

/// UpdateAgentFromDefinition's parameters.
#[derive(Debug, Clone, Default)]
pub struct UpdateAgentFromDefinitionParams {
    pub id: Uuid,
    pub name: String,
    pub role: String,
    pub specialty: String,
    pub color_index: i32,
    pub model: String,
    pub max_concurrency: i32,
    pub current_definition_version_id: Option<Uuid>,
}

/// UpdateAgentFromDefinition: identity lives on the agent row; model and
/// concurrency are denormalized from the current definition for lists and
/// the scheduler.
pub async fn update_agent_from_definition<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateAgentFromDefinitionParams,
) -> sqlx::Result<Option<Agent>> {
    sqlx::query_as(
        "UPDATE agents SET name = $2, role = $3, specialty = $4, color_index = $5, model = $6,
           max_concurrency = $7, current_definition_version_id = $8
         WHERE id = $1 RETURNING *",
    )
    .bind(p.id)
    .bind(&p.name)
    .bind(&p.role)
    .bind(&p.specialty)
    .bind(p.color_index)
    .bind(&p.model)
    .bind(p.max_concurrency)
    .bind(p.current_definition_version_id)
    .fetch_optional(db)
    .await
}

/// CountActiveRunsForAgent.
pub async fn count_active_runs_for_agent<'e>(
    db: impl PgExecutor<'e>,
    agent_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM runs WHERE agent_id = $1 AND state NOT IN ('completed', 'failed', 'cancelled')",
    )
    .bind(agent_id)
    .fetch_one(db)
    .await
}

/// RevokeAgentTokensForAgent.
pub async fn revoke_agent_tokens_for_agent<'e>(
    db: impl PgExecutor<'e>,
    agent_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE agent_tokens SET revoked_at = now() WHERE agent_id = $1 AND revoked_at IS NULL",
    )
    .bind(agent_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// ArchiveAgent.
pub async fn archive_agent<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE agents SET archived_at = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

/// GetDefinitionVersion.
pub async fn get_definition_version<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<AgentDefinitionVersion>> {
    sqlx::query_as("SELECT * FROM agent_definition_versions WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// CreateAgentToken's parameters (`credentials.sql`).
#[derive(Debug, Clone, Default)]
pub struct CreateAgentTokenParams {
    pub agent_id: Uuid,
    pub token_hash: Vec<u8>,
    pub prefix: String,
    pub kind: String,
    pub label: String,
    pub run_id: Option<Uuid>,
    pub created_by_user_id: Option<Uuid>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// CreateAgentToken (`credentials.sql`).
pub async fn create_agent_token<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateAgentTokenParams,
) -> sqlx::Result<AgentToken> {
    sqlx::query_as(
        "INSERT INTO agent_tokens (agent_id, token_hash, prefix, kind, label, run_id, created_by_user_id, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *",
    )
    .bind(p.agent_id)
    .bind(&p.token_hash)
    .bind(&p.prefix)
    .bind(&p.kind)
    .bind(&p.label)
    .bind(p.run_id)
    .bind(p.created_by_user_id)
    .bind(p.expires_at)
    .fetch_one(db)
    .await
}

/// ResolveAgentToken's row: the agent (`sqlc.embed(agents)`) and the token's
/// id, kind, run and last use.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ResolveAgentTokenRow {
    #[sqlx(flatten)]
    pub agent: Agent,
    pub token_id: Uuid,
    pub token_kind: String,
    pub token_run_id: Option<Uuid>,
    pub token_last_used_at: Option<DateTime<Utc>>,
}

/// ResolveAgentToken (`credentials.sql`): a usable token, not revoked, not
/// expired, of an agent that isn't archived.
pub async fn resolve_agent_token<'e>(
    db: impl PgExecutor<'e>,
    token_hash: &[u8],
) -> sqlx::Result<Option<ResolveAgentTokenRow>> {
    sqlx::query_as(
        "SELECT agents.*, agent_tokens.id AS token_id, agent_tokens.kind AS token_kind,
                agent_tokens.run_id AS token_run_id, agent_tokens.last_used_at AS token_last_used_at
         FROM agent_tokens JOIN agents ON agents.id = agent_tokens.agent_id
         WHERE agent_tokens.token_hash = $1
           AND agents.archived_at IS NULL
           AND agent_tokens.revoked_at IS NULL
           AND (agent_tokens.expires_at IS NULL OR agent_tokens.expires_at > now())",
    )
    .bind(token_hash)
    .fetch_optional(db)
    .await
}

/// TouchAgentToken (`credentials.sql`).
pub async fn touch_agent_token<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE agent_tokens SET last_used_at = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
}

/// RevokeAgentToken (`credentials.sql`): the number of tokens revoked.
pub async fn revoke_agent_token<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    agent_id: Uuid,
) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE agent_tokens SET revoked_at = now()
         WHERE id = $1 AND agent_id = $2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(agent_id)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}
