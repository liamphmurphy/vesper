//! Space Coordinator queries: per-space coordinator settings, child-thread
//! lifecycle, spend/approval rollups, taint checks, and Space memory proposals.

use super::models::{ChatSession, ChatSpace, SpaceMemoryProposal};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// Distinct untrusted external-data tools invoked across all runs of a chat,
/// including both direct tool_call events and tainted Code Mode script runs.
pub async fn chat_taint_sources<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(r#"WITH chat_runs AS (
  SELECT c.current_run_id AS run_id FROM chat_sessions c WHERE c.id = $1 AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.run_id FROM chat_messages m WHERE m.session_id = $1 AND m.run_id IS NOT NULL
),
direct_tools AS (
  SELECT DISTINCT (e.payload->>'tool')::text AS source
  FROM run_events e
  JOIN chat_runs cr ON cr.run_id = e.run_id
  WHERE e.type = 'tool_call'
    AND (
      (e.payload->>'tool') LIKE 'mail_%'
      OR (e.payload->>'tool') IN (
        'fetch_url', 'WebFetch', 'get_pr_diff', 'get_pr_review_guide', 'list_pr_checks', 'get_video_transcript',
        'read_library_item', 'list_saved_links', 'search_workspace', 'recall_context',
        'http_get_workspace', 'http_run_request', 'browser_snapshot', 'browser_observe'
      )
    )
),
script_taint AS (
  SELECT DISTINCT elem::text AS source
  FROM run_events e
  JOIN chat_runs cr ON cr.run_id = e.run_id
  CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(e.payload->'taint_sources', '[]'::jsonb)) AS elem
  WHERE e.type = 'script' AND e.payload->>'phase' = 'finished' AND (e.payload->>'tainted')::boolean = true
)
SELECT source FROM direct_tools
UNION
SELECT source FROM script_taint
ORDER BY source"#)
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// A [`chat_tokens_by_chat_ids`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatTokensByChatIdsRow {
    pub chat_id: Uuid,
    pub total_tokens: i64,
}

/// Cumulative input + output tokens per chat for a batch of chat IDs.
pub async fn chat_tokens_by_chat_ids<'e>(
    db: impl PgExecutor<'e>,
    chat_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatTokensByChatIdsRow>> {
    sqlx::query_as(
        r#"WITH chat_runs AS (
  SELECT c.id AS chat_id, c.current_run_id AS run_id
  FROM chat_sessions c
  WHERE c.id = ANY($1::uuid[]) AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.session_id AS chat_id, m.run_id
  FROM chat_messages m
  WHERE m.session_id = ANY($1::uuid[]) AND m.run_id IS NOT NULL
)
SELECT cr.chat_id, coalesce(sum(r.input_tokens + r.output_tokens), 0)::bigint AS total_tokens
FROM chat_runs cr
JOIN runs r ON r.id = cr.run_id
GROUP BY cr.chat_id"#,
    )
    .bind(chat_ids)
    .fetch_all(db)
    .await
}

/// Cumulative input + output tokens across every run segment belonging to this chat.
pub async fn chat_total_tokens<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        r#"SELECT coalesce(sum(r.input_tokens + r.output_tokens), 0)::bigint AS total_tokens
FROM runs r
WHERE r.id IN (
  SELECT c.current_run_id FROM chat_sessions c WHERE c.id = $1 AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.run_id FROM chat_messages m WHERE m.session_id = $1 AND m.run_id IS NOT NULL
)"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// CountActiveSpaceCoordinatorThreads: the coordinator's unarchived threads
/// that are working or waiting on the user.
pub async fn count_active_space_coordinator_threads<'e>(
    db: impl PgExecutor<'e>,
    coordinator_chat_id: Option<Uuid>,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        r#"SELECT count(*)::int FROM chat_sessions
WHERE parent_coordinator_chat_id = $1
  AND NOT archived
  AND coordinator_state IN ('working', 'waiting_on_you')"#,
    )
    .bind(coordinator_chat_id)
    .fetch_optional(db)
    .await
}

/// CountPendingChatApprovals: every kind of pending request in a chat.
pub async fn count_pending_chat_approvals<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(r#"SELECT (
  (SELECT count(*) FROM approval_requests ar WHERE ar.chat_id = $1 AND ar.state = 'pending') +
  (SELECT count(*) FROM push_requests pr WHERE pr.chat_id = $1 AND pr.state = 'pending') +
  (SELECT count(*) FROM connector_approvals ca WHERE ca.chat_id = $1 AND ca.state = 'pending') +
  (SELECT count(*) FROM user_secret_approvals sa WHERE sa.chat_id = $1 AND sa.state = 'pending') +
  (SELECT count(*) FROM vm_dependency_requests vd WHERE vd.chat_id = $1 AND vd.state = 'pending') +
  (SELECT count(*) FROM persona_proposals pp WHERE pp.chat_id = $1 AND pp.state = 'pending') +
  (SELECT count(*) FROM persona_character_proposals pcp WHERE pcp.chat_id = $1 AND pcp.state = 'pending') +
  (SELECT count(*) FROM pr_gate_proposals pgp WHERE pgp.chat_id = $1 AND pgp.state = 'pending')
)::int AS pending_count"#)
        .bind(chat_id)
        .fetch_optional(db)
        .await
}

/// CreateSpaceMemoryProposal's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateSpaceMemoryProposalParams {
    pub workspace_id: Uuid,
    pub space_id: Uuid,
    pub user_id: Uuid,
    pub coordinator_chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub title: String,
    pub fact: String,
    pub why: String,
}

/// CreateSpaceMemoryProposal: a pending Space memory proposal.
pub async fn create_space_memory_proposal<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateSpaceMemoryProposalParams,
) -> sqlx::Result<Option<SpaceMemoryProposal>> {
    sqlx::query_as(r#"INSERT INTO space_memory_proposals (workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
RETURNING id, workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why, state, memory_id, created_at, decided_at"#)
        .bind(p.workspace_id)
        .bind(p.space_id)
        .bind(p.user_id)
        .bind(p.coordinator_chat_id)
        .bind(p.run_id)
        .bind(&p.title)
        .bind(&p.fact)
        .bind(&p.why)
        .fetch_optional(db)
        .await
}

/// DecideSpaceMemoryProposal: decides a pending proposal (`None` when it
/// isn't pending).
pub async fn decide_space_memory_proposal<'e>(
    db: impl PgExecutor<'e>,
    state: &str,
    memory_id: Option<Uuid>,
    id: Uuid,
) -> sqlx::Result<Option<SpaceMemoryProposal>> {
    sqlx::query_as(r#"UPDATE space_memory_proposals SET
  state = $1,
  memory_id = $2,
  decided_at = now()
WHERE id = $3 AND state = 'pending'
RETURNING id, workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why, state, memory_id, created_at, decided_at"#)
        .bind(state)
        .bind(memory_id)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// GetSpaceByCoordinatorChatID: the space a coordinator chat coordinates.
pub async fn get_space_by_coordinator_chat_id<'e>(
    db: impl PgExecutor<'e>,
    coordinator_chat_id: Option<Uuid>,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces
WHERE coordinator_chat_id = $1"#)
        .bind(coordinator_chat_id)
        .fetch_optional(db)
        .await
}

/// GetSpaceMemoryProposal: one of a user's proposals in a space.
pub async fn get_space_memory_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<SpaceMemoryProposal>> {
    sqlx::query_as(r#"SELECT id, workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why, state, memory_id, created_at, decided_at FROM space_memory_proposals
WHERE id = $1 AND space_id = $2 AND workspace_id = $3 AND user_id = $4"#)
        .bind(id)
        .bind(space_id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// A [`list_pending_chat_approval_summaries`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListPendingChatApprovalSummariesRow {
    pub kind: String,
    pub id: String,
    pub summary: String,
    pub created_at: DateTime<Utc>,
}

/// ListPendingChatApprovalSummaries: the chat's 20 newest pending requests
/// of every kind, one line each.
pub async fn list_pending_chat_approval_summaries<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
) -> sqlx::Result<Vec<ListPendingChatApprovalSummariesRow>> {
    sqlx::query_as(r#"SELECT kind, id, summary, created_at FROM (
  SELECT 'approval'::text AS kind, ar.id::text AS id, ar.action_summary::text AS summary, ar.created_at
  FROM approval_requests ar WHERE ar.chat_id = $1 AND ar.state = 'pending'
  UNION ALL
  SELECT 'push_request'::text, pr.id::text, ('Push ' || pr.branch || ': ' || pr.title)::text, pr.created_at
  FROM push_requests pr WHERE pr.chat_id = $1 AND pr.state = 'pending'
  UNION ALL
  SELECT 'connector_approval'::text, ca.id::text, ('Use connector tool ' || ca.tool)::text, ca.created_at
  FROM connector_approvals ca WHERE ca.chat_id = $1 AND ca.state = 'pending'
  UNION ALL
  SELECT 'secret_approval'::text, sa.id::text, (sa.method || ' ' || sa.url)::text, sa.created_at
  FROM user_secret_approvals sa WHERE sa.chat_id = $1 AND sa.state = 'pending'
  UNION ALL
  SELECT 'vm_dep_approval'::text, vd.id::text,
    (CASE WHEN vd.kind = 'capability' THEN 'Enable ' || vd.capability ELSE 'Install Nix: ' || array_to_string(vd.packages, ', ') END)::text,
    vd.created_at
  FROM vm_dependency_requests vd WHERE vd.chat_id = $1 AND vd.state = 'pending'
  UNION ALL
  SELECT 'persona_proposal'::text, pp.id::text, ('Create persona ' || pp.name)::text, pp.created_at
  FROM persona_proposals pp WHERE pp.chat_id = $1 AND pp.state = 'pending'
  UNION ALL
  SELECT 'persona_character_proposal'::text, pcp.id::text, 'Update persona character'::text, pcp.created_at
  FROM persona_character_proposals pcp WHERE pcp.chat_id = $1 AND pcp.state = 'pending'
  UNION ALL
  SELECT 'pr_gate_proposal'::text, pgp.id::text, coalesce(nullif(pgp.summary, ''), 'Update PR gate settings')::text, pgp.created_at
  FROM pr_gate_proposals pgp WHERE pgp.chat_id = $1 AND pgp.state = 'pending'
) items
ORDER BY created_at DESC
LIMIT 20"#)
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// A [`list_space_coordinator_threads`] row: the chat plus its rollups.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListSpaceCoordinatorThreadsRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub title: String,
    pub created_by: Uuid,
    pub agent_id: Uuid,
    pub harness: String,
    pub model: String,
    pub current_run_id: Option<Uuid>,
    pub state: String,
    pub archived: bool,
    pub revision: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub persona_id: Option<Uuid>,
    pub repo_url: Option<String>,
    pub effort: String,
    pub speaker_persona_id: Option<Uuid>,
    pub queued_persona_ids: Vec<Uuid>,
    pub relay_turns: i32,
    pub relay_limit: i32,
    pub interrupt_message_id: Option<Uuid>,
    pub last_read_seq: i64,
    pub hidden: bool,
    pub connector_ids: Option<Vec<Uuid>>,
    pub space_id: Option<Uuid>,
    pub work_branches: Vec<String>,
    pub commit_email: Option<String>,
    pub secret_ids: Option<Vec<Uuid>>,
    pub temporary: bool,
    pub pending_repo_url: Option<String>,
    pub parent_chat_id: Option<Uuid>,
    pub auto_model: bool,
    pub anchor_message_id: Option<Uuid>,
    pub second_opinion: bool,
    pub last_assistant_seq: i64,
    pub compact_pending: bool,
    pub compact_focus: String,
    pub auto_rollover_tokens: Option<i64>,
    pub forked_from_chat_id: Option<Uuid>,
    pub forked_from_message_id: Option<Uuid>,
    pub local_only: bool,
    pub parent_coordinator_chat_id: Option<Uuid>,
    pub coordinator_state: Option<String>,
    pub coordinator_brief: Option<String>,
    pub coordinator_tier: Option<String>,
    pub coordinator_resolution_note: Option<String>,
    pub coordinator_digest: Option<serde_json::Value>,
    pub token_budget_cap: Option<i64>,
    pub budget_paused_reason: Option<String>,
    pub persona_name: String,
    pub persona_color: String,
    pub pending_approvals: i32,
    pub tokens_used: i64,
    pub latest_pr_url: String,
    pub latest_pr_state: String,
    pub latest_pr_number: i32,
    pub latest_pr_branch: String,
}

/// ListSpaceCoordinatorThreads' parameters.
#[derive(Debug, Clone, Default)]
pub struct ListSpaceCoordinatorThreadsParams {
    pub coordinator_chat_id: Option<Uuid>,
    /// Empty lists every state.
    pub states: Vec<String>,
    pub row_limit: i32,
}

/// ListSpaceCoordinatorThreads: the coordinator's unarchived threads, those
/// needing the user first.
pub async fn list_space_coordinator_threads<'e>(
    db: impl PgExecutor<'e>,
    p: &ListSpaceCoordinatorThreadsParams,
) -> sqlx::Result<Vec<ListSpaceCoordinatorThreadsRow>> {
    sqlx::query_as(r#"SELECT
  c.id, c.workspace_id, c.title, c.created_by, c.agent_id, c.harness, c.model, c.current_run_id, c.state, c.archived, c.revision, c.created_at, c.updated_at, c.last_message_at, c.persona_id, c.repo_url, c.effort, c.speaker_persona_id, c.queued_persona_ids, c.relay_turns, c.relay_limit, c.interrupt_message_id, c.last_read_seq, c.hidden, c.connector_ids, c.space_id, c.work_branches, c.commit_email, c.secret_ids, c.temporary, c.pending_repo_url, c.parent_chat_id, c.auto_model, c.anchor_message_id, c.second_opinion, c.last_assistant_seq, c.compact_pending, c.compact_focus, c.auto_rollover_tokens, c.forked_from_chat_id, c.forked_from_message_id, c.local_only, c.parent_coordinator_chat_id, c.coordinator_state, c.coordinator_brief, c.coordinator_tier, c.coordinator_resolution_note, c.coordinator_digest, c.token_budget_cap, c.budget_paused_reason, c.backend_override, c.host_node_id, c.host_approval_mode, c.host_tool_allows, c.preparation_expires_at,
  coalesce(p.name, '')::text AS persona_name,
  coalesce(p.color, '')::text AS persona_color,
  (
    (SELECT count(*) FROM approval_requests ar WHERE ar.chat_id = c.id AND ar.state = 'pending') +
    (SELECT count(*) FROM push_requests pr WHERE pr.chat_id = c.id AND pr.state = 'pending') +
    (SELECT count(*) FROM connector_approvals ca WHERE ca.chat_id = c.id AND ca.state = 'pending') +
    (SELECT count(*) FROM user_secret_approvals sa WHERE sa.chat_id = c.id AND sa.state = 'pending') +
    (SELECT count(*) FROM vm_dependency_requests vd WHERE vd.chat_id = c.id AND vd.state = 'pending') +
    (SELECT count(*) FROM persona_proposals pp WHERE pp.chat_id = c.id AND pp.state = 'pending') +
    (SELECT count(*) FROM persona_character_proposals pcp WHERE pcp.chat_id = c.id AND pcp.state = 'pending') +
    (SELECT count(*) FROM pr_gate_proposals pgp WHERE pgp.chat_id = c.id AND pgp.state = 'pending')
  )::int AS pending_approvals,
  coalesce((
    SELECT sum(r.input_tokens + r.output_tokens)
    FROM runs r
    WHERE r.id IN (
      SELECT c.current_run_id WHERE c.current_run_id IS NOT NULL
      UNION
      SELECT m.run_id FROM chat_messages m WHERE m.session_id = c.id AND m.run_id IS NOT NULL
    )
  ), 0)::bigint AS tokens_used,
  coalesce(pr.pr_url, '')::text AS latest_pr_url,
  coalesce(pr.pr_state, '')::text AS latest_pr_state,
  coalesce(pr.pr_number, 0)::int AS latest_pr_number,
  coalesce(pr.branch, '')::text AS latest_pr_branch
FROM chat_sessions c
LEFT JOIN personas p ON p.id = coalesce(c.speaker_persona_id, c.persona_id)
LEFT JOIN LATERAL (
  SELECT pr.pr_url, pr.pr_state, pr.pr_number, pr.branch
  FROM push_requests pr
  WHERE pr.chat_id = c.id
  ORDER BY pr.created_at DESC
  LIMIT 1
) pr ON true
WHERE c.parent_coordinator_chat_id = $1
  AND NOT c.archived
  AND (cardinality($2::text[]) = 0 OR c.coordinator_state = ANY($2::text[]))
ORDER BY
  CASE c.coordinator_state
    WHEN 'waiting_on_you' THEN 0
    WHEN 'paused_budget' THEN 1
    WHEN 'working' THEN 2
    WHEN 'ready_for_review' THEN 3
    WHEN 'resolved' THEN 4
    ELSE 5
  END,
  coalesce(c.last_message_at, c.updated_at) DESC,
  c.id DESC
LIMIT $3::int"#)
        .bind(p.coordinator_chat_id)
        .bind(&p.states)
        .bind(p.row_limit)
        .fetch_all(db)
        .await
}

/// ListSpaceMemoryProposals' parameters.
#[derive(Debug, Clone, Default)]
pub struct ListSpaceMemoryProposalsParams {
    pub space_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// `None` lists every state.
    pub state: Option<String>,
    pub row_limit: i32,
}

/// ListSpaceMemoryProposals: a user's proposals in a space, newest first.
pub async fn list_space_memory_proposals<'e>(
    db: impl PgExecutor<'e>,
    p: &ListSpaceMemoryProposalsParams,
) -> sqlx::Result<Vec<SpaceMemoryProposal>> {
    sqlx::query_as(r#"SELECT id, workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why, state, memory_id, created_at, decided_at FROM space_memory_proposals
WHERE space_id = $1 AND workspace_id = $2 AND user_id = $3
  AND ($4::text IS NULL OR state = $4)
ORDER BY created_at DESC, id DESC
LIMIT $5::int"#)
        .bind(p.space_id)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.state)
        .bind(p.row_limit)
        .fetch_all(db)
        .await
}

/// LockChatSpace: one of a user's spaces, locked `FOR UPDATE`.
pub async fn lock_chat_space<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
FOR UPDATE"#)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// LockSpaceMemoryProposal: one of a user's proposals in a space, locked
/// `FOR UPDATE`.
pub async fn lock_space_memory_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<SpaceMemoryProposal>> {
    sqlx::query_as(r#"SELECT id, workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why, state, memory_id, created_at, decided_at FROM space_memory_proposals
WHERE id = $1 AND space_id = $2 AND workspace_id = $3 AND user_id = $4
FOR UPDATE"#)
        .bind(id)
        .bind(space_id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// SetChatSessionCoordinatorChild's parameters.
#[derive(Debug, Clone, Default)]
pub struct SetChatSessionCoordinatorChildParams {
    pub parent_coordinator_chat_id: Option<Uuid>,
    pub coordinator_state: Option<String>,
    pub coordinator_brief: Option<String>,
    pub coordinator_tier: Option<String>,
    pub token_budget_cap: Option<i64>,
    pub id: Uuid,
}

/// SetChatSessionCoordinatorChild: makes a chat a coordinator's thread.
pub async fn set_chat_session_coordinator_child<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatSessionCoordinatorChildParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(r#"UPDATE chat_sessions SET
  parent_coordinator_chat_id = $1,
  coordinator_state = $2,
  coordinator_brief = $3,
  coordinator_tier = $4,
  token_budget_cap = $5,
  budget_paused_reason = NULL,
  updated_at = now()
WHERE id = $6
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at"#)
        .bind(p.parent_coordinator_chat_id)
        .bind(&p.coordinator_state)
        .bind(&p.coordinator_brief)
        .bind(&p.coordinator_tier)
        .bind(p.token_budget_cap)
        .bind(p.id)
        .fetch_optional(db)
        .await
}

/// SetChatSpaceCoordinator's parameters.
#[derive(Debug, Clone, Default)]
pub struct SetChatSpaceCoordinatorParams {
    pub clear_coordinator: bool,
    pub coordinator_chat_id: Option<Uuid>,
    pub coordinator_default_tier: Option<String>,
    pub clear_budget: bool,
    pub coordinator_thread_budget_tokens: Option<i64>,
    pub coordinator_max_parallel: Option<i32>,
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
}

/// SetChatSpaceCoordinator: updates a space's coordinator settings; `None`
/// fields keep their value.
pub async fn set_chat_space_coordinator<'e>(
    db: impl PgExecutor<'e>,
    p: &SetChatSpaceCoordinatorParams,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(r#"UPDATE chat_spaces SET
  coordinator_chat_id = CASE WHEN $1::bool THEN NULL::uuid ELSE coalesce($2::uuid, coordinator_chat_id) END,
  coordinator_default_tier = coalesce($3::text, coordinator_default_tier),
  coordinator_thread_budget_tokens = CASE WHEN $4::bool THEN NULL::bigint ELSE coalesce($5::bigint, coordinator_thread_budget_tokens) END,
  coordinator_max_parallel = coalesce($6::int, coordinator_max_parallel),
  updated_at = now()
WHERE id = $7 AND workspace_id = $8 AND user_id = $9
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode"#)
        .bind(p.clear_coordinator)
        .bind(p.coordinator_chat_id)
        .bind(&p.coordinator_default_tier)
        .bind(p.clear_budget)
        .bind(p.coordinator_thread_budget_tokens)
        .bind(p.coordinator_max_parallel)
        .bind(p.id)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .fetch_optional(db)
        .await
}

/// UpdateChatSessionBudgetCap: sets or clears a thread's token budget and
/// its coordinator state.
pub async fn update_chat_session_budget_cap<'e>(
    db: impl PgExecutor<'e>,
    clear_cap: bool,
    token_budget_cap: Option<i64>,
    coordinator_state: Option<&str>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(r#"UPDATE chat_sessions SET
  token_budget_cap = CASE WHEN $1::bool THEN NULL::bigint ELSE coalesce($2::bigint, token_budget_cap) END,
  coordinator_state = $3,
  budget_paused_reason = NULL::text,
  updated_at = now()
WHERE id = $4
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at"#)
        .bind(clear_cap)
        .bind(token_budget_cap)
        .bind(coordinator_state)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// UpdateChatSessionCoordinatorDigest: a thread's state, digest and budget
/// pause reason.
pub async fn update_chat_session_coordinator_digest<'e>(
    db: impl PgExecutor<'e>,
    coordinator_state: Option<&str>,
    coordinator_digest: Option<&serde_json::Value>,
    budget_paused_reason: Option<&str>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(r#"UPDATE chat_sessions SET
  coordinator_state = $1,
  coordinator_digest = $2,
  budget_paused_reason = $3,
  updated_at = now()
WHERE id = $4
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at"#)
        .bind(coordinator_state)
        .bind(coordinator_digest)
        .bind(budget_paused_reason)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// UpdateChatSessionCoordinatorState's parameters.
#[derive(Debug, Clone, Default)]
pub struct UpdateChatSessionCoordinatorStateParams {
    pub coordinator_state: Option<String>,
    pub set_resolution_note: bool,
    pub coordinator_resolution_note: Option<String>,
    pub clear_budget_reason: bool,
    pub budget_paused_reason: Option<String>,
    pub id: Uuid,
}

/// UpdateChatSessionCoordinatorState: a thread's coordinator state, optionally
/// its resolution note and budget pause reason.
pub async fn update_chat_session_coordinator_state<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateChatSessionCoordinatorStateParams,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(r#"UPDATE chat_sessions SET
  coordinator_state = $1,
  coordinator_resolution_note = CASE
    WHEN $2::bool THEN $3::text
    ELSE coordinator_resolution_note
  END,
  budget_paused_reason = CASE
    WHEN $4::bool THEN NULL::text
    ELSE coalesce($5::text, budget_paused_reason)
  END,
  updated_at = now()
WHERE id = $6
RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at"#)
        .bind(&p.coordinator_state)
        .bind(p.set_resolution_note)
        .bind(&p.coordinator_resolution_note)
        .bind(p.clear_budget_reason)
        .bind(&p.budget_paused_reason)
        .bind(p.id)
        .fetch_optional(db)
        .await
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
