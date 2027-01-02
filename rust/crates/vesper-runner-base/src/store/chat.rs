//! Queries on chat sessions, messages,
//! attachments, participants, persona proposals and steers.
//!
//! Each query takes any Postgres executor (`&PgPool`, `&mut *tx`). A
//! single-row query that finds no row returns `Ok(None)`. A query whose
//! custom column list matches a table row exactly returns the
//! [`models`](super::models) struct; the others declare a `…Row` here.
//! `AssistantAgent`, `DefaultChatAgent` and `CreateAssistantAgent` were
//! ported with the agents store and are re-exported from it.

use super::models::{
    ChatAttachment, ChatMessage, ChatSession, ChatSteer, PersonaCharacterProposal, PersonaProposal,
    RunTurn,
};
use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;
use vesper_search::{Kind, SearchRequest};

pub use crate::agents::store::{
    Agent, CreateAssistantAgentParams, assistant_agent, create_assistant_agent, default_chat_agent,
};

/// A `ChatLastErrors` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatLastErrorsRow {
    pub session_id: Uuid,
    pub body_md: String,
}

/// A `ChatMessageCounts` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatMessageCountsRow {
    pub session_id: Uuid,
    pub n: i32,
    pub unread: i32,
}

/// A `ChatParticipants` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatParticipantsRow {
    pub chat_id: Uuid,
    pub persona_id: Uuid,
}

/// A `ChatTurnCitations` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatTurnCitationsRow {
    pub artifact_id: Uuid,
    pub r#type: String,
    pub title: String,
    pub path: Option<String>,
    pub number: Option<i32>,
    pub version_id: Uuid,
    pub version: String,
    pub section: Option<String>,
    pub read_at: DateTime<Utc>,
}

/// A `ExpiredTemporaryChats` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ExpiredTemporaryChatsRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
}

/// A `InterruptedTurnEvents` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct InterruptedTurnEventsRow {
    pub r#type: String,
    pub payload: serde_json::Value,
}

/// A `ListBookmarkedChatMessages` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListBookmarkedChatMessagesRow {
    pub id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub role: String,
    pub body_md: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub run_id: Option<Uuid>,
    pub run_turn_id: Option<Uuid>,
    pub context_refs: serde_json::Value,
    pub citations: serde_json::Value,
    pub usage: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub code_changes: serde_json::Value,
    pub persona_id: Option<Uuid>,
    pub git_branch: Option<String>,
    pub git_commit_sha: Option<String>,
    pub checklist_state: serde_json::Value,
    pub bookmarked: bool,
    pub bookmarked_at: Option<DateTime<Utc>>,
    pub suggested_prompts: serde_json::Value,
    pub persona_name: String,
}

/// A `ListRecentAssistantChecklistMessages` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListRecentAssistantChecklistMessagesRow {
    pub id: Uuid,
    pub seq: i64,
    pub body_md: String,
    pub checklist_state: serde_json::Value,
}

/// A `ListRecentChatMessages` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListRecentChatMessagesRow {
    pub seq: i64,
    pub role: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub body_md: String,
    pub checklist_state: serde_json::Value,
    pub persona_name: String,
}

/// A `PersonaProposalAvatars` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PersonaProposalAvatarsRow {
    pub proposal_id: Uuid,
    pub attachment_id: Option<Uuid>,
    pub avatar_state: String,
}

/// A `RunWebSearchEvents` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunWebSearchEventsRow {
    pub r#type: String,
    pub payload: serde_json::Value,
}

/// A `SearchChatHistory` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SearchChatHistoryRow {
    pub session_id: Uuid,
    pub seq: i64,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub chat_title: String,
    pub archived: bool,
    pub persona_name: String,
    pub snippet: String,
}

/// A `SearchChatMessages` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SearchChatMessagesRow {
    pub id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub chat_title: String,
    pub archived: bool,
    pub persona_name: Option<String>,
    pub snippet: String,
}

/// `CreateChatSession`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatSessionParams {
    pub workspace_id: Uuid,
    pub title: String,
    pub created_by: Uuid,
    pub agent_id: Uuid,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub auto_model: bool,
    pub persona_id: Option<Uuid>,
    pub hidden: bool,
    pub space_id: Option<Uuid>,
    pub temporary: bool,
    pub is_stream: bool,
}

/// `CreateChatSession` (`chat.sql`): Without a persona_id the chat gets its creator's default persona (none
/// when they have no default). Callers check that a given persona_id is the
/// creator's own.
pub async fn create_chat_session<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatSessionParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort, auto_model, persona_id, hidden, space_id, temporary, is_stream)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
  COALESCE($9::uuid, (SELECT p.id FROM personas p WHERE p.workspace_id = $1 AND p.user_id = $3 AND p.is_default)), $10,
  $11, $12, $13)
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(p.workspace_id)
    .bind(&p.title)
    .bind(p.created_by)
    .bind(p.agent_id)
    .bind(&p.harness)
    .bind(&p.model)
    .bind(&p.effort)
    .bind(p.auto_model)
    .bind(p.persona_id)
    .bind(p.hidden)
    .bind(p.space_id)
    .bind(p.temporary)
    .bind(p.is_stream)
    .fetch_optional(db)
    .await
}

/// `SetChatConnectors` (`chat.sql`). `None` stores NULL.
pub async fn set_chat_connectors<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    connector_ids: Option<&[Uuid]>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET connector_ids = $2 WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(connector_ids)
    .fetch_optional(db)
    .await
}

/// `SetChatRepo` (`chat.sql`): The initial repository; subsequent selections use ActivateChatRepository.
pub async fn set_chat_repo<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    repo_url: Option<&str>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET repo_url = $2 WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(repo_url)
    .fetch_optional(db)
    .await
}

/// `SetChatCommitEmail` (`chat.sql`): The address a coding chat's commits are authored as. Not a revision change:
/// it applies from the next turn and can be picked while one runs.
pub async fn set_chat_commit_email<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    commit_email: Option<&str>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET commit_email = $3 WHERE id = $1 AND workspace_id = $2 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(workspace_id)
    .bind(commit_email)
    .fetch_optional(db)
    .await
}

/// `AddChatWorkBranches` (`chat.sql`): Appends the branches a coding chat's persona pushed that it doesn't list
/// yet, keeping the order they were first seen in, up to @max_branches.
pub async fn add_chat_work_branches<'e>(
    db: impl PgExecutor<'e>,
    branches: &[String],
    max_branches: i32,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_sessions SET work_branches = (
  SELECT COALESCE(array_agg(b ORDER BY first), '{}') FROM (
    SELECT b, min(n) AS first FROM unnest(work_branches || $1::text[]) WITH ORDINALITY AS t(b, n)
    GROUP BY b ORDER BY first LIMIT $2::int
  ) kept
)
WHERE id = $3 AND repo_url IS NOT NULL"#,
    )
    .bind(branches)
    .bind(max_branches)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `GetChatSession` (`chat.sql`).
pub async fn get_chat_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at FROM chat_sessions WHERE id = $1 AND workspace_id = $2"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// `AppendChatMessage`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppendChatMessageParams {
    pub session_id: Uuid,
    pub role: String,
    pub body_md: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub run_id: Option<Uuid>,
    pub run_turn_id: Option<Uuid>,
    pub context_refs: serde_json::Value,
    pub citations: serde_json::Value,
    pub usage: Option<serde_json::Value>,
    pub persona_id: Option<Uuid>,
}

/// `AppendChatMessage` (`chat.sql`): seq is allocated in the statement; concurrent appenders to one session collide on
/// UNIQUE (session_id, seq) and the loser must retry.
pub async fn append_chat_message<'e>(
    db: impl PgExecutor<'e>,
    p: &AppendChatMessageParams,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"WITH next AS (
  SELECT COALESCE(MAX(m.seq), 0) + 1 AS seq FROM chat_messages m WHERE m.session_id = $1
), ins AS (
  INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, persona_id)
  SELECT $1, next.seq, $2, $3, $4, $5, $6, $7,
         $8, $9, $10, $11
  FROM next RETURNING id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos
), touch AS (
  UPDATE chat_sessions SET last_message_at = (SELECT created_at FROM ins), updated_at = now()
  WHERE id = $1
)
SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM ins"#,
    )
    .bind(p.session_id)
    .bind(&p.role)
    .bind(&p.body_md)
    .bind(&p.harness)
    .bind(&p.model)
    .bind(p.run_id)
    .bind(p.run_turn_id)
    .bind(&p.context_refs)
    .bind(&p.citations)
    .bind(&p.usage)
    .bind(p.persona_id)
    .fetch_optional(db)
    .await
}

/// `SetChatMessageCodeChanges` (`chat.sql`).
pub async fn set_chat_message_code_changes<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    code_changes: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_messages SET code_changes = $2 WHERE id = $1"#)
        .bind(id)
        .bind(code_changes)
        .execute(db)
        .await?;
    Ok(())
}

/// `SetChatMessageSuggestedPrompts` (`chat.sql`).
pub async fn set_chat_message_suggested_prompts<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    suggested_prompts: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_messages SET suggested_prompts = $2 WHERE id = $1"#)
        .bind(id)
        .bind(suggested_prompts)
        .execute(db)
        .await?;
    Ok(())
}

/// `ListChatMessages` (`chat.sql`).
pub async fn list_chat_messages<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    seq: i64,
    limit: i32,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE session_id = $1 AND seq > $2 ORDER BY seq LIMIT $3"#,
    )
    .bind(session_id)
    .bind(seq)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// `LockChatSession` (`chat.sql`).
pub async fn lock_chat_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at FROM chat_sessions WHERE id = $1 AND workspace_id = $2 FOR UPDATE"#,
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// `LockChatSessionByID` (`chat.sql`).
pub async fn lock_chat_session_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at FROM chat_sessions WHERE id = $1 FOR UPDATE"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `ChatSessionForRun` (`chat.sql`).
pub async fn chat_session_for_run<'e>(
    db: impl PgExecutor<'e>,
    current_run_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at FROM chat_sessions WHERE current_run_id = $1"#,
    )
    .bind(current_run_id)
    .fetch_optional(db)
    .await
}

/// `SetChatRunState` (`chat.sql`).
pub async fn set_chat_run_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    current_run_id: Option<Uuid>,
    state: &str,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET current_run_id = $2, state = $3,
 revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(current_run_id)
    .bind(state)
    .fetch_optional(db)
    .await
}

/// `HasRunningChatTurn` (`chat.sql`).
pub async fn has_running_chat_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM run_turns WHERE run_id = $1 AND status = 'running')::bool"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `FinishUnfinishedChatTurns` (`chat.sql`).
pub async fn finish_unfinished_chat_turns<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE run_turns SET status = 'done', ended_at = coalesce(ended_at, now()), exit_code = 1
WHERE run_id = $1 AND status IN ('pending', 'running')"#,
    )
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `ChatTurnCitations` (`chat.sql`): What a chat run read since a turn began, one row per (artifact, version, section).
pub async fn chat_turn_citations<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
    since: DateTime<Utc>,
) -> sqlx::Result<Vec<ChatTurnCitationsRow>> {
    sqlx::query_as(
        r#"SELECT a.id AS artifact_id, a.type, a.title, a.path, a.number,
       v.id AS version_id, v.label AS version, s.anchor AS section, max(r.read_at)::timestamptz AS read_at
FROM artifact_reads r
JOIN artifact_versions v ON v.id = r.version_id
JOIN artifacts a ON a.id = v.artifact_id
LEFT JOIN artifact_sections s ON s.id = r.section_id
WHERE r.run_id = $1 AND r.read_at >= $2
GROUP BY a.id, v.id, s.anchor
ORDER BY min(r.read_at), a.id, s.anchor NULLS FIRST"#,
    )
    .bind(run_id)
    .bind(since)
    .fetch_all(db)
    .await
}

/// `SetChatSelection`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatSelectionParams {
    pub id: Uuid,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub auto_model: bool,
}

/// `SetChatSelection` (`chat.sql`): Stores the harness/model/effort the next segment turn should use, and
/// whether the model is routed automatically. Callers validate them and hold
/// the chat row lock; the runner applies them on the next message.
pub async fn set_chat_selection<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatSelectionParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET harness = $2, model = $3, effort = $4, auto_model = $5, revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(p.id)
    .bind(&p.harness)
    .bind(&p.model)
    .bind(&p.effort)
    .bind(p.auto_model)
    .fetch_optional(db)
    .await
}

/// Turns a chat's plan mode on or off. Every turn on the chat after this
/// (the person's, a relay's, a queued follow-up's) only reads while it's on.
pub async fn set_chat_plan_mode<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    plan_mode: bool,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET plan_mode = $2, revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(plan_mode)
    .fetch_optional(db)
    .await
}

/// `ListRecentChatMessages` (`chat.sql`): Newest rows first, bounded by limit; bodies are clipped so the read stays small.
/// persona_name is who wrote an assistant message when the chat has several
/// personas (” for the host or a deleted persona).
pub async fn list_recent_chat_messages<'e>(
    db: impl PgExecutor<'e>,
    max_chars: i32,
    session_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<ListRecentChatMessagesRow>> {
    sqlx::query_as(
        r#"SELECT m.seq, m.role, m.harness, m.model, left(m.body_md, $1::int)::text AS body_md, m.checklist_state, COALESCE(p.name, '')::text AS persona_name
FROM chat_messages m LEFT JOIN personas p ON p.id = m.persona_id
WHERE m.session_id = $2 AND m.role IN ('user', 'assistant')
ORDER BY m.seq DESC LIMIT $3"#,
    )
    .bind(max_chars)
    .bind(session_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// `CountChatHistory` (`chat.sql`).
pub async fn count_chat_history<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT count(*)::bigint FROM chat_messages WHERE session_id = $1 AND role IN ('user', 'assistant')"#,
    )
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// Whether the chat's latest reply came from a turn that ran in Plan mode:
/// the plan the person's next Plan message follows up on.
pub async fn last_reply_was_plan<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<bool> {
    let plan: Option<bool> = sqlx::query_scalar(
        r#"SELECT t.plan_mode FROM chat_messages m JOIN run_turns t ON t.id = m.run_turn_id
WHERE m.session_id = $1 AND m.role = 'assistant' ORDER BY m.seq DESC LIMIT 1"#,
    )
    .bind(session_id)
    .fetch_optional(db)
    .await?;
    Ok(plan.unwrap_or(false))
}

/// `ListChatsForUser`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListChatsForUserParams {
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub archived: bool,
    pub scheduled_only: bool,
    pub persona_filter: String,
    pub persona_id: Option<Uuid>,
    pub space_filter: String,
    pub space_id: Option<Uuid>,
    pub row_offset: i32,
    pub row_limit: i32,
}

/// `ListChatsForUser` (`chat.sql`): One page of a person's chats: archived or not, or only persistent scheduled
/// chats when scheduled_only is true.
pub async fn list_chats_for_user<'e>(
    db: impl PgExecutor<'e>,
    p: &ListChatsForUserParams,
) -> sqlx::Result<Vec<ChatSession>> {
    sqlx::query_as(
        r#"SELECT c.id, c.workspace_id, c.title, c.created_by, c.agent_id, c.harness, c.model, c.current_run_id, c.state, c.archived, c.revision, c.created_at, c.updated_at, c.last_message_at, c.persona_id, c.repo_url, c.effort, c.speaker_persona_id, c.queued_persona_ids, c.relay_turns, c.relay_limit, c.interrupt_message_id, c.last_read_seq, c.hidden, c.connector_ids, c.space_id, c.work_branches, c.commit_email, c.secret_ids, c.temporary, c.pending_repo_url, c.parent_chat_id, c.auto_model, c.anchor_message_id, c.second_opinion, c.last_assistant_seq, c.compact_pending, c.compact_focus, c.auto_rollover_tokens, c.forked_from_chat_id, c.forked_from_message_id, c.parent_coordinator_chat_id, c.coordinator_state, c.coordinator_brief, c.coordinator_tier, c.coordinator_resolution_note, c.coordinator_digest, c.token_budget_cap, c.budget_paused_reason, c.backend_override, c.host_node_id, c.host_approval_mode, c.host_tool_allows, c.preparation_expires_at, c.plan_mode, c.is_stream, c.stream_session_rolled_at FROM chat_sessions c
WHERE c.workspace_id = $1 AND c.created_by = $2 AND c.archived = $3 AND NOT c.hidden
  AND (NOT $4::bool OR EXISTS (SELECT 1 FROM scheduled_tasks st WHERE st.chat_id = c.id))
  -- persona_filter: 'all', 'none' (chats without a persona) or 'id': chats
  -- the persona hosts or joined (chat_participants).
  AND CASE $5::text
    WHEN 'all' THEN true
    WHEN 'none' THEN c.persona_id IS NULL
    ELSE c.persona_id = $6::uuid
      OR EXISTS (SELECT 1 FROM chat_participants cp WHERE cp.chat_id = c.id AND cp.persona_id = $6::uuid) END
  -- App conversations are listed only by their app's explicit space id.
  -- space_filter: 'none' (outside any space), 'id' (space_id), else all personal chats.
  AND CASE $7::text
    WHEN 'none' THEN c.space_id IS NULL
    WHEN 'id' THEN c.space_id = $8::uuid
    ELSE NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id = c.space_id AND sp.app IS NOT NULL) END
ORDER BY COALESCE(c.last_message_at, c.created_at) DESC, c.id DESC
LIMIT $10 OFFSET $9"#,
    )
    .bind(p.workspace_id)
    .bind(p.created_by)
    .bind(p.archived)
    .bind(p.scheduled_only)
    .bind(&p.persona_filter)
    .bind(p.persona_id)
    .bind(&p.space_filter)
    .bind(p.space_id)
    .bind(p.row_offset)
    .bind(p.row_limit)
    .fetch_all(db)
    .await
}

/// `UnhideChatSession` (`chat.sql`).
pub async fn unhide_chat_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET hidden = false, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `UnarchiveChatSession` (`chat.sql`).
pub async fn unarchive_chat_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET archived = false, revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `IsScheduledRunChat` (`chat.sql`).
pub async fn is_scheduled_run_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM scheduled_task_runs WHERE chat_id = $1)::bool"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `ChatMessageCounts` (`chat.sql`): n: every message; unread: assistant replies past the person's read position.
pub async fn chat_message_counts<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<ChatMessageCountsRow>> {
    sqlx::query_as(
        r#"SELECT m.session_id, count(*)::int AS n,
  (count(*) FILTER (WHERE m.role = 'assistant' AND m.seq > c.last_read_seq))::int AS unread
FROM chat_messages m JOIN chat_sessions c ON c.id = m.session_id
WHERE m.session_id = ANY($1::uuid[]) GROUP BY m.session_id"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// `ChatLastErrors` (`chat.sql`): The newest system message of each chat; the API shows it as `error` while the chat is failed.
pub async fn chat_last_errors<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<ChatLastErrorsRow>> {
    sqlx::query_as(
        r#"SELECT DISTINCT ON (session_id) session_id, body_md FROM chat_messages
WHERE session_id = ANY($1::uuid[]) AND role = 'system'
ORDER BY session_id, seq DESC"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// `PageChatMessages`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageChatMessagesParams {
    pub session_id: Uuid,
    pub after_seq: Option<i64>,
    pub before_seq: Option<i64>,
    pub newest_first: bool,
    pub row_limit: i32,
}

/// `PageChatMessages` (`chat.sql`): Messages with after < seq < before (either bound optional). newest_first pages
/// back through history; the caller reverses the rows to oldest first.
pub async fn page_chat_messages<'e>(
    db: impl PgExecutor<'e>,
    p: &PageChatMessagesParams,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages
WHERE session_id = $1
  AND ($2::bigint IS NULL OR seq > $2::bigint)
  AND ($3::bigint IS NULL OR seq < $3::bigint)
ORDER BY CASE WHEN $4::bool THEN -seq ELSE seq END
LIMIT $5"#,
    )
    .bind(p.session_id)
    .bind(p.after_seq)
    .bind(p.before_seq)
    .bind(p.newest_first)
    .bind(p.row_limit)
    .fetch_all(db)
    .await
}

/// `ChatMessageForTurn` (`chat.sql`).
pub async fn chat_message_for_turn<'e>(
    db: impl PgExecutor<'e>,
    run_turn_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE run_turn_id = $1 AND role = 'user'"#,
    )
    .bind(run_turn_id)
    .fetch_optional(db)
    .await
}

/// The body of the chat's first message from the person, if it has one:
/// what the chat is about, which keys its always-loaded memory index.
pub async fn chat_opening_message<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'user' ORDER BY seq LIMIT 1",
    )
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `ChatSessionForEndedRun` (`chat.sql`): A segment no longer current is found through the messages it answered.
pub async fn chat_session_for_ended_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT c.id, c.workspace_id, c.title, c.created_by, c.agent_id, c.harness, c.model, c.current_run_id, c.state, c.archived, c.revision, c.created_at, c.updated_at, c.last_message_at, c.persona_id, c.repo_url, c.effort, c.speaker_persona_id, c.queued_persona_ids, c.relay_turns, c.relay_limit, c.interrupt_message_id, c.last_read_seq, c.hidden, c.connector_ids, c.space_id, c.work_branches, c.commit_email, c.secret_ids, c.temporary, c.pending_repo_url, c.parent_chat_id, c.auto_model, c.anchor_message_id, c.second_opinion, c.last_assistant_seq, c.compact_pending, c.compact_focus, c.auto_rollover_tokens, c.forked_from_chat_id, c.forked_from_message_id, c.parent_coordinator_chat_id, c.coordinator_state, c.coordinator_brief, c.coordinator_tier, c.coordinator_resolution_note, c.coordinator_digest, c.token_budget_cap, c.budget_paused_reason, c.backend_override, c.host_node_id, c.host_approval_mode, c.host_tool_allows, c.preparation_expires_at, c.plan_mode, c.is_stream, c.stream_session_rolled_at FROM chat_sessions c
WHERE c.id = (SELECT m.session_id FROM chat_messages m WHERE m.run_id = $1 LIMIT 1)"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `UpdateChatTitleArchived` (`chat.sql`).
pub async fn update_chat_title_archived<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    title: &str,
    archived: bool,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET title = $2, archived = $3, revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(title)
    .bind(archived)
    .fetch_optional(db)
    .await
}

/// `SetChatTitle` (`chat.sql`).
pub async fn set_chat_title<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    title: &str,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET title = $2, revision = revision + 1, updated_at = now()
WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(title)
    .fetch_optional(db)
    .await
}

/// `FirstChatUserMessageBody` (`chat.sql`).
pub async fn first_chat_user_message_body<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        r#"SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'user' ORDER BY seq LIMIT 1"#,
    )
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `DeleteChatSession` (`chat.sql`).
pub async fn delete_chat_session<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM chat_sessions WHERE id = $1"#)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// `OwnsChatRun` (`chat.sql`).
pub async fn owns_chat_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    workspace_id: Uuid,
    viewer: Uuid,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        r#"SELECT (
  EXISTS (
    SELECT 1 FROM chat_sessions s
    WHERE s.current_run_id = $1::uuid
      AND s.workspace_id = $2
      AND s.created_by = $3
  ) OR EXISTS (
    SELECT 1 FROM chat_messages m
    JOIN chat_sessions s ON s.id = m.session_id
    WHERE m.run_id = $1::uuid
      AND s.workspace_id = $2
      AND s.created_by = $3
  )
)::boolean"#,
    )
    .bind(run_id)
    .bind(workspace_id)
    .bind(viewer)
    .fetch_optional(db)
    .await
}

/// `SetChatAgent` (`chat.sql`).
pub async fn set_chat_agent<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    agent_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_sessions SET agent_id = $2 WHERE id = $1"#)
        .bind(id)
        .bind(agent_id)
        .execute(db)
        .await?;
    Ok(())
}

/// `CreateChatAttachment`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatAttachmentParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
}

/// `CreateChatAttachment` (`chat.sql`).
pub async fn create_chat_attachment<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatAttachmentParams,
) -> sqlx::Result<Option<ChatAttachment>> {
    sqlx::query_as(
        r#"INSERT INTO chat_attachments (workspace_id, user_id, filename, content_type, size_bytes, blob_key)
VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source"#,
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.filename)
    .bind(&p.content_type)
    .bind(p.size_bytes)
    .bind(&p.blob_key)
    .fetch_optional(db)
    .await
}

/// `GetChatAttachment` (`chat.sql`).
pub async fn get_chat_attachment<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ChatAttachment>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source FROM chat_attachments WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#,
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// `AttachChatAttachments` (`chat.sql`): Binds the caller's own unattached uploads to a message; ids that don't
/// qualify are simply not returned, so the caller compares counts.
pub async fn attach_chat_attachments<'e>(
    db: impl PgExecutor<'e>,
    message_id: Option<Uuid>,
    ids: &[Uuid],
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ChatAttachment>> {
    sqlx::query_as(
        r#"UPDATE chat_attachments SET message_id = $1
WHERE id = ANY($2::uuid[]) AND workspace_id = $3 AND user_id = $4 AND message_id IS NULL
RETURNING id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source"#,
    )
    .bind(message_id)
    .bind(ids)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// `CreateGeneratedChatAttachment`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateGeneratedChatAttachmentParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub message_id: Option<Uuid>,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
}

/// `CreateGeneratedChatAttachment` (`chat.sql`): An image the assistant generated, bound to its own message.
pub async fn create_generated_chat_attachment<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateGeneratedChatAttachmentParams,
) -> sqlx::Result<Option<ChatAttachment>> {
    sqlx::query_as(
        r#"INSERT INTO chat_attachments (workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, source)
VALUES ($1, $2, $3, $4, $5, $6, $7, 'generated') RETURNING id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source"#,
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.message_id)
    .bind(&p.filename)
    .bind(&p.content_type)
    .bind(p.size_bytes)
    .bind(&p.blob_key)
    .fetch_optional(db)
    .await
}

/// `ChatAttachmentBytes` (`chat.sql`): What a person has stored in uploads, for the per-person cap (generated
/// images don't count against what they may upload).
pub async fn chat_attachment_bytes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS total FROM chat_attachments WHERE workspace_id = $1 AND user_id = $2 AND source = 'upload'"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// `ChatGeneratedImageBytes` (`chat.sql`): What a person's assistant chats have generated, for the separate cap on
/// generated images: each stored object once, whether a chat or the Library
/// (which keeps them after their chat is deleted) holds it.
pub async fn chat_generated_image_bytes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS total FROM (
  SELECT blob_key, size_bytes FROM chat_attachments WHERE chat_attachments.workspace_id = $1 AND chat_attachments.user_id = $2 AND source = 'generated'
  UNION
  SELECT blob_key, size_bytes FROM library_items WHERE library_items.workspace_id = $1 AND library_items.user_id = $2
  UNION
  SELECT i.blob_key, i.size_bytes FROM workflow_step_images i JOIN workflow_runs r ON r.id = i.run_id WHERE r.workspace_id = $1 AND r.user_id = $2
) stored"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Generated media bytes stored by chats belonging to a specific Space.
pub async fn space_generated_media_bytes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS total FROM (
  SELECT a.blob_key, a.size_bytes
  FROM chat_attachments a
  JOIN chat_messages m ON m.id = a.message_id
  JOIN chat_sessions c ON c.id = m.session_id
  WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.source = 'generated' AND c.space_id = $3
  UNION
  SELECT l.blob_key, l.size_bytes
  FROM library_items l
  JOIN chat_sessions c ON c.id = l.chat_id
  WHERE l.workspace_id = $1 AND l.user_id = $2 AND c.space_id = $3
) stored"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// Personal generated media bytes excluding items produced inside Spaces that
/// define their own `generated_media_quota_gb` bucket.
pub async fn personal_generated_media_bytes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT COALESCE(sum(size_bytes), 0)::bigint AS total FROM (
  SELECT a.blob_key, a.size_bytes
  FROM chat_attachments a
  LEFT JOIN chat_messages m ON m.id = a.message_id
  LEFT JOIN chat_sessions c ON c.id = m.session_id
  LEFT JOIN chat_spaces s ON s.id = c.space_id
  WHERE a.workspace_id = $1 AND a.user_id = $2 AND a.source = 'generated'
    AND (s.id IS NULL OR NOT (s.resource_overrides ? 'generated_media_quota_gb'))
  UNION
  SELECT l.blob_key, l.size_bytes
  FROM library_items l
  LEFT JOIN chat_sessions c ON c.id = l.chat_id
  LEFT JOIN chat_spaces s ON s.id = c.space_id
  WHERE l.workspace_id = $1 AND l.user_id = $2
    AND (s.id IS NULL OR NOT (s.resource_overrides ? 'generated_media_quota_gb'))
  UNION
  SELECT i.blob_key, i.size_bytes
  FROM workflow_step_images i
  JOIN workflow_runs r ON r.id = i.run_id
  WHERE r.workspace_id = $1 AND r.user_id = $2
) stored"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Resolved media storage budget for either a Space-scoped media bucket or the
/// user's baseline personal Library, always bounded by the global safety cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaQuotaBudget {
    pub used_bytes: i64,
    pub limit_bytes: i64,
    pub global_used_bytes: i64,
    pub global_limit_bytes: i64,
    pub is_space_bucket: bool,
}

impl MediaQuotaBudget {
    pub fn can_add(&self, additional_bytes: i64) -> bool {
        self.used_bytes.saturating_add(additional_bytes) <= self.limit_bytes
            && self.global_used_bytes.saturating_add(additional_bytes) <= self.global_limit_bytes
    }

    pub fn is_full(&self) -> bool {
        self.used_bytes >= self.limit_bytes || self.global_used_bytes >= self.global_limit_bytes
    }

    pub fn record_added(&mut self, additional_bytes: i64) {
        self.used_bytes = self.used_bytes.saturating_add(additional_bytes);
        self.global_used_bytes = self.global_used_bytes.saturating_add(additional_bytes);
    }

    pub fn limit_label(&self) -> String {
        let limit = if self.global_used_bytes >= self.global_limit_bytes {
            self.global_limit_bytes
        } else {
            self.limit_bytes
        };
        format!("{} GB", (limit >> 30).max(1))
    }
}

/// Resolves the effective media storage budget for `(workspace_id, user_id)`
/// with optional `space_id` (or `chat_id` to look up its Space).
pub async fn resolve_media_quota_budget(
    pool: &sqlx::PgPool,
    workspace_id: Uuid,
    user_id: Uuid,
    space_id: Option<Uuid>,
    chat_id: Option<Uuid>,
) -> sqlx::Result<MediaQuotaBudget> {
    use vesper_core::space_resources::{
        DEFAULT_DESKTOP_OVERLAY_GB, DEFAULT_GENERATED_MEDIA_QUOTA_GB,
        MAX_GLOBAL_GENERATED_MEDIA_STORAGE_BYTES, SpaceResourceOverrides,
    };

    let resolved_space_id = match space_id {
        Some(sid) => Some(sid),
        None => match chat_id {
            Some(cid) => sqlx::query_scalar::<_, Option<Uuid>>(
                "SELECT space_id FROM chat_sessions WHERE id = $1",
            )
            .bind(cid)
            .fetch_optional(pool)
            .await?
            .flatten(),
            None => None,
        },
    };

    let global_used = chat_generated_image_bytes(pool, workspace_id, user_id)
        .await?
        .unwrap_or(0);

    if let Some(sid) = resolved_space_id
        && let Some(raw) = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT resource_overrides FROM chat_spaces WHERE id = $1",
        )
        .bind(sid)
        .fetch_optional(pool)
        .await?
    {
        let overrides = SpaceResourceOverrides::parse_clamped(&raw);
        let eff = overrides.resolve(DEFAULT_DESKTOP_OVERLAY_GB);
        if eff.has_custom_media_quota {
            let space_used = space_generated_media_bytes(pool, workspace_id, user_id, sid)
                .await?
                .unwrap_or(0);
            return Ok(MediaQuotaBudget {
                used_bytes: space_used,
                limit_bytes: eff.generated_media_quota_bytes,
                global_used_bytes: global_used,
                global_limit_bytes: MAX_GLOBAL_GENERATED_MEDIA_STORAGE_BYTES,
                is_space_bucket: true,
            });
        }
    }

    let personal_used = personal_generated_media_bytes(pool, workspace_id, user_id)
        .await?
        .unwrap_or(0);
    Ok(MediaQuotaBudget {
        used_bytes: personal_used,
        limit_bytes: (DEFAULT_GENERATED_MEDIA_QUOTA_GB as i64) << 30,
        global_used_bytes: global_used,
        global_limit_bytes: MAX_GLOBAL_GENERATED_MEDIA_STORAGE_BYTES,
        is_space_bucket: false,
    })
}

/// Resolves the effective [`vesper_core::space_resources::EffectiveSpaceResources`]
/// for a Space id (or falls back to server defaults if absent).
pub async fn resolve_effective_space_resources(
    pool: &sqlx::PgPool,
    space_id: Option<Uuid>,
    default_desktop_overlay_gb: u64,
) -> vesper_core::space_resources::EffectiveSpaceResources {
    use vesper_core::space_resources::SpaceResourceOverrides;
    if let Some(sid) = space_id
        && let Ok(Some(raw)) = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT resource_overrides FROM chat_spaces WHERE id = $1",
        )
        .bind(sid)
        .fetch_optional(pool)
        .await
    {
        return SpaceResourceOverrides::parse_clamped(&raw).resolve(default_desktop_overlay_gb);
    }
    SpaceResourceOverrides::default().resolve(default_desktop_overlay_gb)
}

/// Resolves the effective [`vesper_core::space_resources::EffectiveSpaceResources`]
/// for a chat id (looking up its Space if any).
pub async fn resolve_effective_chat_resources(
    pool: &sqlx::PgPool,
    chat_id: Option<Uuid>,
    default_desktop_overlay_gb: u64,
) -> vesper_core::space_resources::EffectiveSpaceResources {
    let space_id = match chat_id {
        Some(cid) => sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT space_id FROM chat_sessions WHERE id = $1",
        )
        .bind(cid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten(),
        None => None,
    };
    resolve_effective_space_resources(pool, space_id, default_desktop_overlay_gb).await
}

/// Resolves the effective [`vesper_core::space_resources::EffectiveSpaceResources`]
/// for a run id (looking up its chat's Space if any).
pub async fn resolve_effective_run_resources(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    default_desktop_overlay_gb: u64,
) -> vesper_core::space_resources::EffectiveSpaceResources {
    let space_id = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT cs.space_id FROM chat_sessions cs WHERE cs.current_run_id = $1 LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let space_id = match space_id {
        Some(sid) => Some(sid),
        None => sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT cs.space_id FROM chat_messages m JOIN chat_sessions cs ON cs.id = m.session_id WHERE m.run_id = $1 LIMIT 1",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten(),
    };
    resolve_effective_space_resources(pool, space_id, default_desktop_overlay_gb).await
}

/// `DeleteStaleChatAttachments` (`chat.sql`): Removes up to row_limit uploads never sent (or detached by a chat's
/// deletion) that are older than the cutoff, returning their blob keys. SKIP
/// LOCKED lets several runners sweep at once; a row a message is binding at
/// the same moment is re-checked after its lock and survives. Keys the
/// Library or a workflow run still holds are not returned: their objects stay.
pub async fn delete_stale_chat_attachments<'e>(
    db: impl PgExecutor<'e>,
    cutoff: DateTime<Utc>,
    row_limit: i32,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        r#"WITH d AS (
  DELETE FROM chat_attachments
  WHERE id IN (
    SELECT id FROM chat_attachments
    WHERE message_id IS NULL AND created_at < $1::timestamptz
    ORDER BY created_at LIMIT $2 FOR UPDATE SKIP LOCKED
  ) AND message_id IS NULL
  RETURNING blob_key
)
SELECT d.blob_key FROM d WHERE NOT EXISTS (SELECT 1 FROM library_items l WHERE l.blob_key = d.blob_key)
  AND NOT EXISTS (SELECT 1 FROM workflow_step_images i WHERE i.blob_key = d.blob_key)"#,
    )
    .bind(cutoff)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// `ListChatAttachmentsForMessages` (`chat.sql`): Images generated in one turn share a created_at (one transaction), so name
/// order breaks the tie.
pub async fn list_chat_attachments_for_messages<'e>(
    db: impl PgExecutor<'e>,
    message_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatAttachment>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source FROM chat_attachments WHERE message_id = ANY($1::uuid[]) ORDER BY created_at, filename, id"#,
    )
    .bind(message_ids)
    .fetch_all(db)
    .await
}

/// `ChatUserMentions` (`chat.sql`): Whether the person wrote text in this run's conversation (any segment).
pub async fn chat_user_mentions<'e>(
    db: impl PgExecutor<'e>,
    text: &str,
    run_id: Option<Uuid>,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
  SELECT 1 FROM chat_messages m
  WHERE m.role = 'user' AND strpos(m.body_md, $1::text) > 0
    AND m.session_id IN (SELECT c.session_id FROM chat_messages c WHERE c.run_id = $2)
) AS mentioned"#,
    )
    .bind(text)
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `RunWebSearchEvents` (`chat.sql`): A run's WebSearch calls and results, for the WebFetch allowlist.
pub async fn run_web_search_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<RunWebSearchEventsRow>> {
    sqlx::query_as(
        r#"SELECT type, payload FROM run_events
WHERE run_id = $1 AND type IN ('tool_call', 'tool_result') AND payload->>'tool' = 'WebSearch'
ORDER BY seq"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// `SetChatSpeaker`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatSpeakerParams {
    pub speaker_persona_id: Option<Uuid>,
    pub queued_persona_ids: Vec<Uuid>,
    pub relay_turns: i32,
    pub relay_limit: i32,
    pub id: Uuid,
}

/// `SetChatSpeaker` (`chat.sql`): Who answers the next turn, who is queued after them, the relay count and
/// its limit. Not a revision bump: it changes together with the turn's state.
pub async fn set_chat_speaker<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatSpeakerParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET speaker_persona_id = $1, queued_persona_ids = $2::uuid[], relay_turns = $3, relay_limit = $4
WHERE id = $5 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(p.speaker_persona_id)
    .bind(&p.queued_persona_ids)
    .bind(p.relay_turns)
    .bind(p.relay_limit)
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `AddChatParticipant` (`chat.sql`).
pub async fn add_chat_participant<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    persona_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO chat_participants (chat_id, persona_id) VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
    )
    .bind(chat_id)
    .bind(persona_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `RemoveChatParticipant` (`chat.sql`).
pub async fn remove_chat_participant<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    persona_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM chat_participants WHERE chat_id = $1 AND persona_id = $2"#)
        .bind(chat_id)
        .bind(persona_id)
        .execute(db)
        .await?;
    Ok(())
}

/// `ChatParticipants` (`chat.sql`): Personas brought into these chats besides their hosts, in the order they joined.
pub async fn chat_participants<'e>(
    db: impl PgExecutor<'e>,
    chat_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatParticipantsRow>> {
    sqlx::query_as(
        r#"SELECT chat_id, persona_id FROM chat_participants WHERE chat_id = ANY($1::uuid[]) ORDER BY joined_at, persona_id"#,
    )
    .bind(chat_ids)
    .fetch_all(db)
    .await
}

/// `CreatePersonaProposal`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreatePersonaProposalParams {
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub proposed_by: Option<Uuid>,
    pub name: String,
    pub tone: String,
    pub color: String,
    pub custom_instructions: String,
    pub reason: String,
    pub avatar_job_id: Option<Uuid>,
    pub character_svg: Option<String>,
    pub suggest_followups: Option<bool>,
}

/// `CreatePersonaProposal` (`chat.sql`).
pub async fn create_persona_proposal<'e>(
    db: impl PgExecutor<'e>,
    p: &CreatePersonaProposalParams,
) -> sqlx::Result<Option<PersonaProposal>> {
    sqlx::query_as(
        r#"INSERT INTO persona_proposals (chat_id, run_id, proposed_by, name, tone, color, custom_instructions, reason, avatar_job_id, character_svg, suggest_followups)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, COALESCE($11::boolean, true)) RETURNING id, chat_id, run_id, proposed_by, name, tone, color, custom_instructions, reason, state, persona_id, created_at, decided_at, avatar_job_id, character_svg, suggest_followups"#,
    )
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.proposed_by)
    .bind(&p.name)
    .bind(&p.tone)
    .bind(&p.color)
    .bind(&p.custom_instructions)
    .bind(&p.reason)
    .bind(p.avatar_job_id)
    .bind(&p.character_svg)
    .bind(p.suggest_followups)
    .fetch_optional(db)
    .await
}

/// `PersonaProposalAvatars` (`chat.sql`): Where each proposal's picture stands. An image is linked to its job when
/// the turn that asked for it finishes, in the same transaction that ends the
/// turn; a turn that ended without one, or a failed job, made none.
pub async fn persona_proposal_avatars<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<PersonaProposalAvatarsRow>> {
    sqlx::query_as(
        r#"SELECT p.id AS proposal_id, j.attachment_id,
  (CASE WHEN j.attachment_id IS NOT NULL THEN 'ready'
        WHEN j.state = 'failed' OR t.ended_at IS NOT NULL THEN 'failed'
        ELSE 'pending' END)::text AS avatar_state
FROM persona_proposals p
JOIN chat_image_jobs j ON j.id = p.avatar_job_id
JOIN run_turns t ON t.id = j.turn_id
WHERE p.id = ANY($1::uuid[])"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// `CountPendingPersonaProposals` (`chat.sql`).
pub async fn count_pending_persona_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM persona_proposals WHERE chat_id = $1 AND state = 'pending'"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `ListPersonaProposals` (`chat.sql`).
pub async fn list_persona_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<PersonaProposal>> {
    sqlx::query_as(
        r#"SELECT id, chat_id, run_id, proposed_by, name, tone, color, custom_instructions, reason, state, persona_id, created_at, decided_at, avatar_job_id, character_svg, suggest_followups FROM persona_proposals WHERE chat_id = $1 ORDER BY created_at, id"#,
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// `LockPersonaProposal` (`chat.sql`).
pub async fn lock_persona_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Option<PersonaProposal>> {
    sqlx::query_as(
        r#"SELECT id, chat_id, run_id, proposed_by, name, tone, color, custom_instructions, reason, state, persona_id, created_at, decided_at, avatar_job_id, character_svg, suggest_followups FROM persona_proposals WHERE id = $1 AND chat_id = $2 FOR UPDATE"#,
    )
    .bind(id)
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `DecidePersonaProposal` (`chat.sql`).
pub async fn decide_persona_proposal<'e>(
    db: impl PgExecutor<'e>,
    state: &str,
    persona_id: Option<Uuid>,
    id: Uuid,
) -> sqlx::Result<Option<PersonaProposal>> {
    sqlx::query_as(
        r#"UPDATE persona_proposals SET state = $1, persona_id = $2, decided_at = now()
WHERE id = $3 RETURNING id, chat_id, run_id, proposed_by, name, tone, color, custom_instructions, reason, state, persona_id, created_at, decided_at, avatar_job_id, character_svg, suggest_followups"#,
    )
    .bind(state)
    .bind(persona_id)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `SupersedePendingCharacterProposals` (`chat.sql`).
pub async fn supersede_pending_character_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    target_persona_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE persona_character_proposals
SET state = 'superseded', decided_at = now()
WHERE chat_id = $1 AND target_persona_id = $2 AND state = 'pending'"#,
    )
    .bind(chat_id)
    .bind(target_persona_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `CreatePersonaCharacterProposal`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreatePersonaCharacterProposalParams {
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub proposed_by: Option<Uuid>,
    pub target_persona_id: Uuid,
    pub character_svg: String,
    pub summary: String,
}

/// `CreatePersonaCharacterProposal` (`chat.sql`).
pub async fn create_persona_character_proposal<'e>(
    db: impl PgExecutor<'e>,
    p: &CreatePersonaCharacterProposalParams,
) -> sqlx::Result<Option<PersonaCharacterProposal>> {
    sqlx::query_as(
        r#"INSERT INTO persona_character_proposals (chat_id, run_id, proposed_by, target_persona_id, character_svg, summary)
VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, chat_id, run_id, proposed_by, target_persona_id, character_svg, summary, state, created_at, decided_at"#,
    )
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.proposed_by)
    .bind(p.target_persona_id)
    .bind(&p.character_svg)
    .bind(&p.summary)
    .fetch_optional(db)
    .await
}

/// `CountPendingPersonaCharacterProposals` (`chat.sql`).
pub async fn count_pending_persona_character_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM persona_character_proposals WHERE chat_id = $1 AND state = 'pending'"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `ListPersonaCharacterProposals` (`chat.sql`).
pub async fn list_persona_character_proposals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<PersonaCharacterProposal>> {
    sqlx::query_as(
        r#"SELECT id, chat_id, run_id, proposed_by, target_persona_id, character_svg, summary, state, created_at, decided_at FROM persona_character_proposals WHERE chat_id = $1 ORDER BY created_at, id"#,
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// `LockPersonaCharacterProposal` (`chat.sql`).
pub async fn lock_persona_character_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Option<PersonaCharacterProposal>> {
    sqlx::query_as(
        r#"SELECT id, chat_id, run_id, proposed_by, target_persona_id, character_svg, summary, state, created_at, decided_at FROM persona_character_proposals WHERE id = $1 AND chat_id = $2 FOR UPDATE"#,
    )
    .bind(id)
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `DecidePersonaCharacterProposal` (`chat.sql`).
pub async fn decide_persona_character_proposal<'e>(
    db: impl PgExecutor<'e>,
    state: &str,
    id: Uuid,
) -> sqlx::Result<Option<PersonaCharacterProposal>> {
    sqlx::query_as(
        r#"UPDATE persona_character_proposals SET state = $1, decided_at = now()
WHERE id = $2 RETURNING id, chat_id, run_id, proposed_by, target_persona_id, character_svg, summary, state, created_at, decided_at"#,
    )
    .bind(state)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `BumpChatRevision` (`chat.sql`): A change only the chat's payload shows (participants, proposals): clients
/// refetch on chat.updated.
pub async fn bump_chat_revision<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET revision = revision + 1, updated_at = now() WHERE id = $1 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `SetChatInterrupt` (`chat.sql`): The message waiting for an interrupted reply to stop; NULL clears it.
/// Not a revision bump: it changes together with the turn's state.
pub async fn set_chat_interrupt<'e>(
    db: impl PgExecutor<'e>,
    interrupt_message_id: Option<Uuid>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions SET interrupt_message_id = $1
WHERE id = $2 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(interrupt_message_id)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `GetChatMessage` (`chat.sql`).
pub async fn get_chat_message<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE id = $1"#,
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// `SetChatMessageTurn`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetChatMessageTurnParams {
    pub id: Uuid,
    pub run_id: Option<Uuid>,
    pub run_turn_id: Option<Uuid>,
    pub harness: Option<String>,
    pub model: Option<String>,
}

/// `SetChatMessageTurn` (`chat.sql`): Binds a waiting interruption to the turn that answers it, so the runner
/// loads its context refs and attachments.
pub async fn set_chat_message_turn<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatMessageTurnParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_messages SET run_id = $2, run_turn_id = $3, harness = $4, model = $5 WHERE id = $1"#,
    )
    .bind(p.id)
    .bind(p.run_id)
    .bind(p.run_turn_id)
    .bind(&p.harness)
    .bind(&p.model)
    .execute(db)
    .await?;
    Ok(())
}

/// `PreviousChatUserMessage` (`chat.sql`).
pub async fn previous_chat_user_message<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    seq: i64,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE session_id = $1 AND role = 'user' AND seq < $2
ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(session_id)
    .bind(seq)
    .fetch_optional(db)
    .await
}

/// The person's newest messages since the chat's last reply, oldest first, at
/// most `limit`: ones whose turn ended without answering them.
pub async fn unanswered_chat_user_messages<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    limit: i64,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT * FROM (SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages
WHERE session_id = $1 AND role = 'user'
  AND seq > coalesce((SELECT max(seq) FROM chat_messages WHERE session_id = $1 AND role = 'assistant'), 0)
ORDER BY seq DESC LIMIT $2) m ORDER BY seq"#,
    )
    .bind(session_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// `InterruptedTurnEvents` (`chat.sql`): What an interrupted reply had written and which tools it called, oldest first.
pub async fn interrupted_turn_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    at: DateTime<Utc>,
) -> sqlx::Result<Vec<InterruptedTurnEventsRow>> {
    sqlx::query_as(
        r#"SELECT type, payload FROM run_events
WHERE run_id = $1 AND at >= $2 AND (type = 'tool_call' OR (type = 'message' AND payload->>'role' = 'assistant'))
ORDER BY seq LIMIT 200"#,
    )
    .bind(run_id)
    .bind(at)
    .fetch_all(db)
    .await
}

/// `PendingChatTurn` (`chat.sql`): The newest turn not yet claimed: what a chat interruption replaces when
/// the reply hadn't started.
pub async fn pending_chat_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(
        r#"SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken FROM run_turns WHERE run_id = $1 AND status = 'pending' ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `MarkChatRead` (`chat.sql`): Moves the read position forward, never past the chat's last message.
pub async fn mark_chat_read<'e>(db: impl PgExecutor<'e>, seq: i64, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_sessions c SET last_read_seq = least($1::bigint, m.top)
FROM (SELECT coalesce(max(seq), 0) AS top FROM chat_messages WHERE session_id = $2) m
WHERE c.id = $2 AND c.last_read_seq < least($1::bigint, m.top)"#,
    )
    .bind(seq)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `LastChatUserMessage` (`chat.sql`).
pub async fn last_chat_user_message<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE session_id = $1 AND role = 'user' ORDER BY seq DESC LIMIT 1"#,
    )
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `DeleteChatMessagesAfter` (`chat.sql`).
pub async fn delete_chat_messages_after<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    seq: i64,
) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM chat_messages WHERE session_id = $1 AND seq > $2"#)
        .bind(session_id)
        .bind(seq)
        .execute(db)
        .await?;
    Ok(())
}

/// `SetChatMessageBody` (`chat.sql`).
pub async fn set_chat_message_body<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    body_md: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_messages SET body_md = $2 WHERE id = $1"#)
        .bind(id)
        .bind(body_md)
        .execute(db)
        .await?;
    Ok(())
}

/// `SetChatMessageChecklistState` (`chat.sql`).
pub async fn set_chat_message_checklist_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
    checklist_state: &serde_json::Value,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"UPDATE chat_messages
SET checklist_state = $3
WHERE id = $1 AND session_id = $2
RETURNING id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos"#,
    )
    .bind(id)
    .bind(session_id)
    .bind(checklist_state)
    .fetch_optional(db)
    .await
}

/// `SetChatMessageBookmark` (`chat.sql`).
pub async fn set_chat_message_bookmark<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
    bookmarked: bool,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"UPDATE chat_messages
SET bookmarked = $3,
    bookmarked_at = CASE WHEN $3 THEN now() ELSE NULL END
WHERE id = $1 AND session_id = $2
RETURNING id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos"#,
    )
    .bind(id)
    .bind(session_id)
    .bind(bookmarked)
    .fetch_optional(db)
    .await
}

/// `ListBookmarkedChatMessages` (`chat.sql`).
pub async fn list_bookmarked_chat_messages<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    limit: i32,
) -> sqlx::Result<Vec<ListBookmarkedChatMessagesRow>> {
    sqlx::query_as(
        r#"SELECT m.id, m.session_id, m.seq, m.role, m.body_md, m.harness, m.model, m.run_id, m.run_turn_id, m.context_refs, m.citations, m.usage, m.created_at, m.code_changes, m.persona_id, m.git_branch, m.git_commit_sha, m.checklist_state, m.bookmarked, m.bookmarked_at, m.suggested_prompts, COALESCE(p.name, '') AS persona_name
FROM chat_messages m
LEFT JOIN personas p ON p.id = m.persona_id
WHERE m.session_id = $1 AND m.bookmarked = true
ORDER BY m.seq ASC
LIMIT $2"#,
    )
    .bind(session_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// `ListRecentAssistantChecklistMessages` (`chat.sql`).
pub async fn list_recent_assistant_checklist_messages<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
) -> sqlx::Result<Vec<ListRecentAssistantChecklistMessagesRow>> {
    sqlx::query_as(
        r#"SELECT id, seq, body_md, checklist_state
FROM chat_messages
WHERE session_id = $1 AND role = 'assistant' AND checklist_state <> '{}'::jsonb
ORDER BY seq DESC
LIMIT 5"#,
    )
    .bind(session_id)
    .fetch_all(db)
    .await
}

/// `SearchChatMessages` (`chat.sql`): The caller's own messages matching a web-style query, best first. The snippet
/// marks each match with the private-use characters U+E000 and U+E001.
///
/// The text match and ranking come from the search index; the SQL re-checks
/// each candidate (own, not hidden or temporary, not an app Space).
pub async fn search_chat_messages(
    db: &PgPool,
    query: &str,
    workspace_id: Uuid,
    user_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<SearchChatMessagesRow>> {
    if row_limit <= 0 || query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let req = SearchRequest::new(workspace_id, query)
        .kinds([Kind::Message])
        .viewer(user_id)
        .limit(search_overfetch(row_limit));
    let found = vesper_search::search(db, req).await.map_err(search_err)?;
    if found.hits.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = found.hits.iter().map(|h| h.id).collect();
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        session_id: Uuid,
        seq: i64,
        role: String,
        created_at: DateTime<Utc>,
        chat_title: String,
        archived: bool,
        persona_name: Option<String>,
    }
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT m.id, m.session_id, m.seq, m.role, m.created_at, c.title AS chat_title, c.archived, p.name AS persona_name
FROM chat_messages m
JOIN chat_sessions c ON c.id = m.session_id
LEFT JOIN personas p ON p.id = COALESCE(m.persona_id, c.persona_id)
WHERE m.id = ANY($1::uuid[])
  AND c.workspace_id = $2 AND c.created_by = $3 AND NOT c.hidden AND NOT c.temporary
  AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id = c.space_id AND sp.app IS NOT NULL)
  AND m.role IN ('user', 'assistant')
ORDER BY array_position($1::uuid[], m.id)
LIMIT $4"#,
    )
    .bind(&ids)
    .bind(workspace_id)
    .bind(user_id)
    .bind(i64::from(row_limit))
    .fetch_all(db)
    .await?;
    let snippets: std::collections::HashMap<Uuid, &str> = found
        .hits
        .iter()
        .map(|h| (h.id, h.snippet.as_str()))
        .collect();
    Ok(rows
        .into_iter()
        .map(|r| SearchChatMessagesRow {
            snippet: private_use_marks(snippets.get(&r.id).copied().unwrap_or_default()),
            id: r.id,
            session_id: r.session_id,
            seq: r.seq,
            role: r.role,
            created_at: r.created_at,
            chat_title: r.chat_title,
            archived: r.archived,
            persona_name: r.persona_name,
        })
        .collect())
}

/// Candidates to ask the index for: the SQL re-check drops some, so ask for more than `limit`.
fn search_overfetch(limit: i32) -> usize {
    usize::try_from(limit)
        .unwrap_or(0)
        .saturating_mul(4)
        .clamp(50, 500)
}

fn search_err(e: vesper_search::Error) -> sqlx::Error {
    match e {
        vesper_search::Error::Db(e) => e,
        other => sqlx::Error::Protocol(other.to_string()),
    }
}

/// The index's `«…»` snippet markers as the private-use characters U+E000 / U+E001.
fn private_use_marks(snippet: &str) -> String {
    snippet.replace('«', "\u{e000}").replace('»', "\u{e001}")
}

/// `SearchChatHistory`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchChatHistoryParams {
    pub row_limit: i32,
    pub query: String,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub current_chat_id: Uuid,
    pub any_persona: bool,
    pub persona_id: Option<Uuid>,
}

/// `SearchChatHistory` (`chat.sql`): Past chats a chat's persona may look back on, best match first: the
/// person's own chats other than this one, never temporary ones and never
/// internal hidden chats (asides, workflow containers) except one-off prompt
/// scheduled runs whose results appear in the Inbox, and unless any_persona
/// only the chats this persona hosted or spoke in (a chat without a persona
/// sees only chats without one). One row per chat, its best matching message,
/// with the snippet marked like SearchChatMessages.
pub async fn search_chat_history(
    db: &PgPool,
    p: &SearchChatHistoryParams,
) -> sqlx::Result<Vec<SearchChatHistoryRow>> {
    if p.row_limit <= 0 || p.query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let req = SearchRequest::new(p.workspace_id, p.query.as_str())
        .kinds([Kind::Message])
        .viewer(p.user_id)
        .limit(search_overfetch(p.row_limit));
    let found = vesper_search::search(db, req).await.map_err(search_err)?;
    // Hits come best first: the first one seen for a chat is its best message.
    let mut seen = std::collections::HashSet::new();
    let mut best: Vec<(Uuid, String)> = Vec::new();
    for h in &found.hits {
        if seen.insert(h.parent_id.clone().unwrap_or_default()) {
            best.push((h.id, private_use_marks(&h.snippet)));
        }
    }
    if best.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = best.iter().map(|(id, _)| *id).collect();
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        session_id: Uuid,
        seq: i64,
        role: String,
        created_at: DateTime<Utc>,
        chat_title: String,
        archived: bool,
        persona_name: String,
    }
    let rows: Vec<Row> = sqlx::query_as(
        r#"SELECT m.id, m.session_id, m.seq, m.role, m.created_at, c.title AS chat_title, c.archived, COALESCE(p.name, '')::text AS persona_name
FROM chat_messages m
JOIN chat_sessions c ON c.id = m.session_id
LEFT JOIN personas p ON p.id = COALESCE(m.persona_id, c.persona_id)
WHERE m.id = ANY($1::uuid[])
  AND c.workspace_id = $2 AND c.created_by = $3
  AND c.id <> $4
  AND (NOT c.hidden OR EXISTS (SELECT 1 FROM scheduled_task_runs sr WHERE sr.chat_id = c.id AND sr.workflow_run_id IS NULL))
  AND NOT c.temporary
  AND ($5::bool
    OR c.persona_id IS NOT DISTINCT FROM $6::uuid
    OR EXISTS (SELECT 1 FROM chat_messages pm WHERE pm.session_id = c.id AND pm.persona_id = $6::uuid))
  AND m.role IN ('user', 'assistant')
ORDER BY array_position($1::uuid[], m.id)
LIMIT $7"#,
    )
    .bind(&ids)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.current_chat_id)
    .bind(p.any_persona)
    .bind(p.persona_id)
    .bind(i64::from(p.row_limit))
    .fetch_all(db)
    .await?;
    let snippets: std::collections::HashMap<Uuid, &str> =
        best.iter().map(|(id, s)| (*id, s.as_str())).collect();
    Ok(rows
        .into_iter()
        .map(|r| SearchChatHistoryRow {
            snippet: snippets.get(&r.id).copied().unwrap_or_default().to_owned(),
            session_id: r.session_id,
            seq: r.seq,
            role: r.role,
            created_at: r.created_at,
            chat_title: r.chat_title,
            archived: r.archived,
            persona_name: r.persona_name,
        })
        .collect())
}

/// `ChatHistorySession`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatHistorySessionParams {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub any_persona: bool,
    pub persona_id: Option<Uuid>,
}

/// `ChatHistorySession` (`chat.sql`): One past chat, under the same rules as SearchChatHistory; no row when this
/// chat's persona may not read it.
pub async fn chat_history_session<'e>(
    db: impl PgExecutor<'e>,
    p: &ChatHistorySessionParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"SELECT c.id, c.workspace_id, c.title, c.created_by, c.agent_id, c.harness, c.model, c.current_run_id, c.state, c.archived, c.revision, c.created_at, c.updated_at, c.last_message_at, c.persona_id, c.repo_url, c.effort, c.speaker_persona_id, c.queued_persona_ids, c.relay_turns, c.relay_limit, c.interrupt_message_id, c.last_read_seq, c.hidden, c.connector_ids, c.space_id, c.work_branches, c.commit_email, c.secret_ids, c.temporary, c.pending_repo_url, c.parent_chat_id, c.auto_model, c.anchor_message_id, c.second_opinion, c.last_assistant_seq, c.compact_pending, c.compact_focus, c.auto_rollover_tokens, c.forked_from_chat_id, c.forked_from_message_id, c.parent_coordinator_chat_id, c.coordinator_state, c.coordinator_brief, c.coordinator_tier, c.coordinator_resolution_note, c.coordinator_digest, c.token_budget_cap, c.budget_paused_reason, c.backend_override, c.host_node_id, c.host_approval_mode, c.host_tool_allows, c.preparation_expires_at, c.plan_mode, c.is_stream, c.stream_session_rolled_at FROM chat_sessions c
WHERE c.id = $1 AND c.workspace_id = $2 AND c.created_by = $3
  AND (NOT c.hidden OR EXISTS (SELECT 1 FROM scheduled_task_runs sr WHERE sr.chat_id = c.id AND sr.workflow_run_id IS NULL))
  AND NOT c.temporary
  AND ($4::bool
    OR c.persona_id IS NOT DISTINCT FROM $5::uuid
    OR EXISTS (SELECT 1 FROM chat_messages pm WHERE pm.session_id = c.id AND pm.persona_id = $5::uuid))"#,
    )
    .bind(p.id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.any_persona)
    .bind(p.persona_id)
    .fetch_optional(db)
    .await
}

/// `ExpiredTemporaryChats` (`chat.sql`): Temporary chats idle since before the cutoff, with nothing running, oldest
/// first: the sweep deletes them.
pub async fn expired_temporary_chats<'e>(
    db: impl PgExecutor<'e>,
    cutoff: Option<DateTime<Utc>>,
    row_limit: i32,
) -> sqlx::Result<Vec<ExpiredTemporaryChatsRow>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, created_by FROM chat_sessions
WHERE temporary AND state <> 'running' AND COALESCE(last_message_at, created_at) < $1
ORDER BY COALESCE(last_message_at, created_at)
LIMIT $2"#,
    )
    .bind(cutoff)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// `CreateChatSteer`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateChatSteerParams {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub message_id: Uuid,
    pub body: String,
    pub file_path: Option<String>,
    pub line_number: Option<i32>,
    pub end_line_number: Option<i32>,
    pub hunk_context: Option<String>,
}

/// `CreateChatSteer` (`chat.sql`).
pub async fn create_chat_steer<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateChatSteerParams,
) -> sqlx::Result<Option<ChatSteer>> {
    sqlx::query_as(
        r#"INSERT INTO chat_steers (session_id, run_id, message_id, body, file_path, line_number, end_line_number, hunk_context)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context"#,
    )
    .bind(p.session_id)
    .bind(p.run_id)
    .bind(p.message_id)
    .bind(&p.body)
    .bind(&p.file_path)
    .bind(p.line_number)
    .bind(p.end_line_number)
    .bind(&p.hunk_context)
    .fetch_optional(db)
    .await
}

/// `ListChatSteers` (`chat.sql`).
pub async fn list_chat_steers<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<ChatSteer>> {
    sqlx::query_as(
        r#"SELECT id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context FROM chat_steers
WHERE session_id = $1
ORDER BY created_at DESC, id DESC
LIMIT $2"#,
    )
    .bind(session_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// `GetChatSteer` (`chat.sql`).
pub async fn get_chat_steer<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatSteer>> {
    sqlx::query_as(
        r#"SELECT id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context FROM chat_steers WHERE id = $1 AND session_id = $2"#,
    )
    .bind(id)
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `DeletePendingChatSteer` (`chat.sql`).
pub async fn delete_pending_chat_steer<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatSteer>> {
    sqlx::query_as(
        r#"DELETE FROM chat_steers
WHERE id = $1 AND session_id = $2 AND state = 'pending'
RETURNING id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context"#,
    )
    .bind(id)
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `DeleteChatMessageByID` (`chat.sql`).
pub async fn delete_chat_message_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"DELETE FROM chat_messages WHERE id = $1 AND session_id = $2"#)
        .bind(id)
        .bind(session_id)
        .execute(db)
        .await?;
    Ok(())
}

/// `ClaimNextChatSteer` (`chat.sql`).
pub async fn claim_next_chat_steer<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<ChatSteer>> {
    sqlx::query_as(
        r#"UPDATE chat_steers SET state = 'delivered', delivered_at = now()
WHERE chat_steers.id = (
  SELECT cs.id FROM chat_steers cs WHERE cs.run_id = $1 AND cs.state = 'pending'
  ORDER BY cs.created_at, cs.id LIMIT 1 FOR UPDATE SKIP LOCKED
)
RETURNING id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `MarkChatSteerState` (`chat.sql`).
pub async fn mark_chat_steer_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_steers SET state = $2 WHERE id = $1"#)
        .bind(id)
        .bind(state)
        .execute(db)
        .await?;
    Ok(())
}

/// `TakeNextPendingChatSteer` (`chat.sql`).
pub async fn take_next_pending_chat_steer<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<ChatSteer>> {
    sqlx::query_as(
        r#"UPDATE chat_steers SET state = 'fallback', delivered_at = now()
WHERE chat_steers.id = (
  SELECT cs.id FROM chat_steers cs WHERE cs.run_id = $1 AND cs.state = 'pending'
  ORDER BY cs.created_at, cs.id LIMIT 1 FOR UPDATE SKIP LOCKED
)
RETURNING id, session_id, run_id, message_id, body, state, created_at, delivered_at, file_path, line_number, end_line_number, hunk_context"#,
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// `ExpireRunChatSteers` (`chat.sql`).
pub async fn expire_run_chat_steers<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_steers SET state = 'expired' WHERE run_id = $1 AND state = 'pending'"#,
    )
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `SetChatCompactPending` (`chat.sql`).
pub async fn set_chat_compact_pending<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    compact_pending: bool,
    compact_focus: &str,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions
SET compact_pending = $2, compact_focus = $3, updated_at = now(), revision = revision + 1
WHERE id = $1
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(compact_pending)
    .bind(compact_focus)
    .fetch_optional(db)
    .await
}

/// `SetChatAutoRollover` (`chat.sql`).
pub async fn set_chat_auto_rollover<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    auto_rollover_tokens: Option<i64>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"UPDATE chat_sessions
SET auto_rollover_tokens = $2, updated_at = now(), revision = revision + 1
WHERE id = $1
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(id)
    .bind(auto_rollover_tokens)
    .fetch_optional(db)
    .await
}

/// `CreateForkedChatSession`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreateForkedChatSessionParams {
    pub workspace_id: Uuid,
    pub title: String,
    pub created_by: Uuid,
    pub agent_id: Uuid,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub auto_model: bool,
    pub persona_id: Option<Uuid>,
    pub speaker_persona_id: Option<Uuid>,
    pub repo_url: Option<String>,
    pub commit_email: Option<String>,
    pub space_id: Option<Uuid>,
    /// `None` is NULL.
    pub connector_ids: Option<Vec<Uuid>>,
    /// `None` is NULL.
    pub secret_ids: Option<Vec<Uuid>>,
    pub auto_rollover_tokens: Option<i64>,
    pub forked_from_chat_id: Option<Uuid>,
    pub forked_from_message_id: Option<Uuid>,
    pub last_message_at: Option<DateTime<Utc>>,
}

/// `CreateForkedChatSession` (`chat.sql`).
pub async fn create_forked_chat_session<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateForkedChatSessionParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        r#"INSERT INTO chat_sessions (
  workspace_id, title, created_by, agent_id, harness, model, effort, auto_model,
  persona_id, speaker_persona_id, repo_url, commit_email, space_id, connector_ids, secret_ids,
  auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, last_message_at
)
VALUES (
  $1, $2, $3, $4, $5, $6, $7, $8,
  $9, $10, $11, $12, $13, $14, $15,
  $16, $17, $18, $19
)
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at"#,
    )
    .bind(p.workspace_id)
    .bind(&p.title)
    .bind(p.created_by)
    .bind(p.agent_id)
    .bind(&p.harness)
    .bind(&p.model)
    .bind(&p.effort)
    .bind(p.auto_model)
    .bind(p.persona_id)
    .bind(p.speaker_persona_id)
    .bind(&p.repo_url)
    .bind(&p.commit_email)
    .bind(p.space_id)
    .bind(&p.connector_ids)
    .bind(&p.secret_ids)
    .bind(p.auto_rollover_tokens)
    .bind(p.forked_from_chat_id)
    .bind(p.forked_from_message_id)
    .bind(p.last_message_at)
    .fetch_optional(db)
    .await
}

/// `GetChatMessageByID` (`chat.sql`).
pub async fn get_chat_message_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE id = $1 AND session_id = $2"#,
    )
    .bind(id)
    .bind(session_id)
    .fetch_optional(db)
    .await
}

/// `ListChatMessagesUpToSeq` (`chat.sql`).
pub async fn list_chat_messages_up_to_seq<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    seq: i64,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(
        r#"SELECT id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos FROM chat_messages WHERE session_id = $1 AND seq <= $2 ORDER BY seq ASC"#,
    )
    .bind(session_id)
    .bind(seq)
    .fetch_all(db)
    .await
}

/// `CopyChatMessageForFork`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CopyChatMessageForForkParams {
    pub session_id: Uuid,
    pub seq: i64,
    pub role: String,
    pub body_md: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub context_refs: serde_json::Value,
    pub citations: serde_json::Value,
    pub code_changes: serde_json::Value,
    pub persona_id: Option<Uuid>,
    pub git_branch: Option<String>,
    pub git_commit_sha: Option<String>,
    pub photos: Option<serde_json::Value>,
}

/// `CopyChatMessageForFork` (`chat.sql`).
pub async fn copy_chat_message_for_fork<'e>(
    db: impl PgExecutor<'e>,
    p: &CopyChatMessageForForkParams,
) -> sqlx::Result<Option<ChatMessage>> {
    sqlx::query_as(
        r#"INSERT INTO chat_messages (
  session_id, seq, role, body_md, harness, model, context_refs, citations, code_changes, persona_id, git_branch, git_commit_sha, photos
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
RETURNING id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos"#,
    )
    .bind(p.session_id)
    .bind(p.seq)
    .bind(&p.role)
    .bind(&p.body_md)
    .bind(&p.harness)
    .bind(&p.model)
    .bind(&p.context_refs)
    .bind(&p.citations)
    .bind(&p.code_changes)
    .bind(p.persona_id)
    .bind(&p.git_branch)
    .bind(&p.git_commit_sha)
    .bind(&p.photos)
    .fetch_optional(db)
    .await
}

/// `SetChatMessageGitRef` (`chat.sql`).
pub async fn set_chat_message_git_ref<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    git_branch: Option<&str>,
    git_commit_sha: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE chat_messages SET git_branch = $2, git_commit_sha = $3 WHERE id = $1"#)
        .bind(id)
        .bind(git_branch)
        .bind(git_commit_sha)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;

const CHAT_MESSAGE_COLUMNS: &str = "id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts, delivery_id, photos";

/// `DesignFeedbackBetween` (`designs.sql`): the review feedback notices
/// (system messages that carry a canvas ref) posted after one user message
/// and before another, for the later one's turn.
pub async fn design_feedback_between<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    after_seq: i64,
    before_seq: i64,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CHAT_MESSAGE_COLUMNS} FROM chat_messages
WHERE session_id = $1 AND role = 'system' AND seq > $2 AND seq < $3
  AND context_refs @> '[{{\"kind\": \"canvas\"}}]'::jsonb
ORDER BY seq"
    )))
    .bind(session_id)
    .bind(after_seq)
    .bind(before_seq)
    .fetch_all(db)
    .await
}

/// `MockupFeedbackBetween` (`designs.sql`): the mockup review notices
/// (system messages that carry an artifact ref) posted after one user message
/// and before another, for the later one's turn.
pub async fn mockup_feedback_between<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    after_seq: i64,
    before_seq: i64,
) -> sqlx::Result<Vec<ChatMessage>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CHAT_MESSAGE_COLUMNS} FROM chat_messages
WHERE session_id = $1 AND role = 'system' AND seq > $2 AND seq < $3
  AND context_refs @> '[{{\"kind\": \"artifact\"}}]'::jsonb
ORDER BY seq"
    )))
    .bind(session_id)
    .bind(after_seq)
    .bind(before_seq)
    .fetch_all(db)
    .await
}

const CHAT_SESSION_COLUMNS: &str = "id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at, plan_mode, is_stream, stream_session_rolled_at";

/// Finds the active (unarchived) continuous Persona Stream for a user + persona
/// when that persona has streams enabled.
pub async fn get_persona_stream_session<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    persona_id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CHAT_SESSION_COLUMNS} FROM chat_sessions
WHERE workspace_id = $1 AND created_by = $2 AND persona_id = $3 AND is_stream AND NOT archived
  AND EXISTS (SELECT 1 FROM personas p WHERE p.id = chat_sessions.persona_id AND p.stream_enabled)
LIMIT 1"
    )))
    .bind(workspace_id)
    .bind(user_id)
    .bind(persona_id)
    .fetch_optional(db)
    .await
}

/// Lists every active Persona Stream belonging to a user in a workspace
/// for personas that currently have streams enabled.
pub async fn list_persona_stream_sessions<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ChatSession>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CHAT_SESSION_COLUMNS} FROM chat_sessions
WHERE workspace_id = $1 AND created_by = $2 AND is_stream AND NOT archived
  AND EXISTS (SELECT 1 FROM personas p WHERE p.id = chat_sessions.persona_id AND p.stream_enabled)
ORDER BY COALESCE(last_message_at, created_at) DESC, id"
    )))
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// Records when a Persona Stream rolled over onto a fresh harness session.
pub async fn set_chat_stream_session_rolled_at<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    rolled_at: DateTime<Utc>,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE chat_sessions SET stream_session_rolled_at = $2, updated_at = now()
WHERE id = $1
RETURNING {CHAT_SESSION_COLUMNS}"
    )))
    .bind(id)
    .bind(rolled_at)
    .fetch_optional(db)
    .await
}
