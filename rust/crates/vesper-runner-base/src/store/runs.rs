//! Queries on runs, their turns and events, and
//! approval requests.

use super::models::{ApprovalRequest, ChatSession, Run, RunEvent, RunTurn};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// ActiveRunsForAgent: the agent's runs not yet in a terminal state.
pub async fn active_runs_for_agent<'e>(
    db: impl PgExecutor<'e>,
    agent_id: Uuid,
) -> sqlx::Result<Vec<Run>> {
    sqlx::query_as(r#"SELECT r.id, r.workspace_id, r.agent_id, r.mode, r.state, r.wait_reason, r.resolved_spec, r.definition_version_id, r.harness, r.model, r.harness_session_id, r.outcome, r.tool_calls, r.input_tokens, r.output_tokens, r.cost_usd_micros, r.cost_source, r.started_at, r.ended_at, r.created_at, r.updated_at, r.dispatched_by_user_id, r.runner_id, r.workspace_volume, r.idle_turns, r.purpose, r.setup_ms, r.harness_ms, r.hold_until, r.hold_started_at, r.hold_attempts, r.hold_reset_known, r.checkpoint_branch, r.checkpoint_at, r.checkpoint_error, r.workspace_host_path, r.execution_token, r.execution_expires_at, r.context_tokens, r.report, r.rollover_requested, r.chat_tool_names, r.assigned_node_id FROM runs r
WHERE r.agent_id = $1 AND r.state NOT IN ('completed', 'failed', 'cancelled')
ORDER BY r.started_at"#)
        .bind(agent_id)
        .fetch_all(db)
        .await
}

/// AddRunEvent: appends one event to a run.
pub async fn add_run_event<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    typ: &str,
    payload: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(r#"INSERT INTO run_events (run_id, type, payload) VALUES ($1, $2, $3)"#)
        .bind(run_id)
        .bind(typ)
        .bind(payload)
        .execute(db)
        .await?;
    Ok(())
}

/// AddRunEvents: appends events to a run in order; `payloads[i]` is the JSON
/// text of the event typed `types[i]`.
pub async fn add_run_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    types: &[String],
    payloads: &[String],
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO run_events (run_id, type, payload)
SELECT $1::uuid, t.typ, p.payload::jsonb
FROM unnest($2::text[]) WITH ORDINALITY AS t(typ, i)
JOIN unnest($3::text[]) WITH ORDINALITY AS p(payload, i) USING (i)
ORDER BY t.i"#,
    )
    .bind(run_id)
    .bind(types)
    .bind(payloads)
    .execute(db)
    .await?;
    Ok(())
}

/// Adds wall-clock milliseconds to a run's phase timings (NULL counts as 0).
pub async fn add_run_timing<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    setup_ms: i64,
    harness_ms: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE runs SET setup_ms = coalesce(setup_ms, 0) + $2::bigint,
  harness_ms = coalesce(harness_ms, 0) + $3::bigint
WHERE id = $1"#,
    )
    .bind(id)
    .bind(setup_ms)
    .bind(harness_ms)
    .execute(db)
    .await?;
    Ok(())
}

/// AddRunUsage's parameters.
#[derive(Debug, Clone, Default)]
pub struct AddRunUsageParams {
    pub id: Uuid,
    pub tool_calls: i32,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd_micros: i64,
    pub cost_source: Option<String>,
}

/// AddRunUsage: adds a turn's usage to the run's totals.
pub async fn add_run_usage<'e>(
    db: impl PgExecutor<'e>,
    p: &AddRunUsageParams,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(r#"UPDATE runs SET tool_calls = tool_calls + $2, input_tokens = input_tokens + $3, output_tokens = output_tokens + $4,
  cost_usd_micros = cost_usd_micros + $5,
  cost_source = CASE WHEN cost_source IN ('unknown','partial') OR $6::text = 'unknown' THEN
    CASE WHEN cost_usd_micros + $5 > 0 THEN 'partial' ELSE 'unknown' END
    ELSE coalesce(cost_source, $6) END
WHERE id = $1 RETURNING id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id"#)
        .bind(p.id)
        .bind(p.tool_calls)
        .bind(p.input_tokens)
        .bind(p.output_tokens)
        .bind(p.cost_usd_micros)
        .bind(&p.cost_source)
        .fetch_optional(db)
        .await
}

/// A [`cache_usage_for_runs`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CacheUsageForRunsRow {
    pub run_id: Uuid,
    pub cached_input_tokens: i64,
    pub reported_input_tokens: i64,
}

/// New turns explicitly record cache coverage; older Codex/Claude turns can be
/// recovered from the saved counters. Unsupported/unmanaged input stays unknown.
pub async fn cache_usage_for_runs<'e>(
    db: impl PgExecutor<'e>,
    run_ids: &[Uuid],
) -> sqlx::Result<Vec<CacheUsageForRunsRow>> {
    sqlx::query_as(r#"WITH counters AS (
  SELECT t.run_id,
    greatest(coalesce((t.usage->>'input_tokens')::bigint, 0), 0) AS input,
    greatest(coalesce((t.usage->>'cached_tokens')::bigint, 0), 0) AS cached,
    CASE WHEN t.usage ? 'cache_reported_input_tokens'
      THEN greatest(coalesce((t.usage->>'cache_reported_input_tokens')::bigint, 0), 0)
      WHEN t.usage ? 'cached_tokens' AND (t.usage ? 'session_input_tokens' OR t.usage->>'cost_source' = 'harness')
        AND r.harness IN ('codex','claude-code')
      THEN greatest(coalesce((t.usage->>'input_tokens')::bigint, 0), 0)
      ELSE 0 END AS reported
  FROM run_turns t JOIN runs r ON r.id=t.run_id
  WHERE t.run_id = ANY($1::uuid[])
)
SELECT run_id, sum(least(cached, reported, input))::bigint AS cached_input_tokens,
  sum(least(reported, input))::bigint AS reported_input_tokens
FROM counters GROUP BY run_id"#)
        .bind(run_ids)
        .fetch_all(db)
        .await
}

/// The chat a chat run belongs to: its current run or an earlier segment.
pub async fn chat_session_of_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(r#"SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at FROM (
  SELECT id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at FROM chat_sessions WHERE current_run_id = $1::uuid
  UNION ALL
  SELECT s.id, s.workspace_id, s.title, s.created_by, s.agent_id, s.harness, s.model, s.current_run_id, s.state, s.archived, s.revision, s.created_at, s.updated_at, s.last_message_at, s.persona_id, s.repo_url, s.effort, s.speaker_persona_id, s.queued_persona_ids, s.relay_turns, s.relay_limit, s.interrupt_message_id, s.last_read_seq, s.hidden, s.connector_ids, s.space_id, s.work_branches, s.commit_email, s.secret_ids, s.temporary, s.pending_repo_url, s.parent_chat_id, s.auto_model, s.anchor_message_id, s.second_opinion, s.last_assistant_seq, s.compact_pending, s.compact_focus, s.auto_rollover_tokens, s.forked_from_chat_id, s.forked_from_message_id, s.local_only, s.parent_coordinator_chat_id, s.coordinator_state, s.coordinator_brief, s.coordinator_tier, s.coordinator_resolution_note, s.coordinator_digest, s.token_budget_cap, s.budget_paused_reason, s.backend_override, s.host_node_id, s.host_approval_mode, s.host_tool_allows, s.preparation_expires_at FROM chat_messages m JOIN chat_sessions s ON s.id = m.session_id WHERE m.run_id = $1::uuid
) matched
LIMIT 1"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// A [`chat_sessions_of_runs`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatSessionsOfRunsRow {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub title: String,
}

/// ChatSessionsOfRuns: the chat each of the runs belongs to.
pub async fn chat_sessions_of_runs<'e>(
    db: impl PgExecutor<'e>,
    run_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatSessionsOfRunsRow>> {
    sqlx::query_as(r#"SELECT DISTINCT ON (matched.run_id) matched.run_id::uuid AS run_id, matched.chat_id, matched.title
FROM (
  SELECT c.current_run_id AS run_id, c.id AS chat_id, c.title, 0 AS prio
  FROM chat_sessions c
  WHERE c.current_run_id = ANY($1::uuid[])
  UNION ALL
  SELECT m.run_id AS run_id, c.id AS chat_id, c.title, 1 AS prio
  FROM chat_messages m
  JOIN chat_sessions c ON c.id = m.session_id
  WHERE m.run_id = ANY($1::uuid[])
) matched
ORDER BY matched.run_id, matched.prio"#)
        .bind(run_ids)
        .fetch_all(db)
        .await
}

/// Marks an approved request as executing exactly once (concurrent callers lose).
pub async fn claim_approval_execution<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    run_id: Uuid,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"UPDATE approval_requests SET executed_at = now()
WHERE id = $1 AND run_id = $2 AND state = 'approved' AND executed_at IS NULL
RETURNING id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at"#)
        .bind(id)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// CountPendingApprovals: the workspace's pending approval requests.
pub async fn count_pending_approvals<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(r#"SELECT count(*)::int FROM approval_requests WHERE workspace_id = $1 AND state = 'pending'"#)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// CreateApproval's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateApprovalParams {
    pub workspace_id: Uuid,
    pub run_id: Uuid,
    pub agent_id: Uuid,
    pub scope: String,
    pub action_summary: String,
    /// jsonb.
    pub action_detail: serde_json::Value,
    pub risk_summary: String,
    pub chat_id: Option<Uuid>,
}

/// CreateApproval: a pending approval request.
pub async fn create_approval<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateApprovalParams,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"INSERT INTO approval_requests (workspace_id, run_id, chat_id, agent_id, scope, action_summary, action_detail, risk_summary)
VALUES ($1, $2, $8, $3, $4, $5, $6, $7) RETURNING id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at"#)
        .bind(p.workspace_id)
        .bind(p.run_id)
        .bind(p.agent_id)
        .bind(&p.scope)
        .bind(&p.action_summary)
        .bind(&p.action_detail)
        .bind(&p.risk_summary)
        .bind(p.chat_id)
        .fetch_optional(db)
        .await
}

/// CreateRun's parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateRunParams {
    pub workspace_id: Uuid,
    pub agent_id: Uuid,
    pub mode: String,
    pub state: String,
    /// jsonb.
    pub resolved_spec: serde_json::Value,
    pub definition_version_id: Option<Uuid>,
    pub harness: String,
    pub model: String,
    pub purpose: String,
}

/// CreateRun: a new run.
pub async fn create_run<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateRunParams,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(r#"INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, definition_version_id, harness, model, purpose)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id"#)
        .bind(p.workspace_id)
        .bind(p.agent_id)
        .bind(&p.mode)
        .bind(&p.state)
        .bind(&p.resolved_spec)
        .bind(p.definition_version_id)
        .bind(&p.harness)
        .bind(&p.model)
        .bind(&p.purpose)
        .fetch_optional(db)
        .await
}

/// DecideApproval: decides a pending request (`None` when it isn't pending).
pub async fn decide_approval<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    decided_by_user_id: Option<Uuid>,
    decision_note: &str,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"UPDATE approval_requests SET state = $2, decided_by_user_id = $3, decided_at = now(), decision_note = $4
WHERE id = $1 AND state = 'pending' RETURNING id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at"#)
        .bind(id)
        .bind(state)
        .bind(decided_by_user_id)
        .bind(decision_note)
        .fetch_optional(db)
        .await
}

/// DecidedApprovalsSince: the run's requests decided after `decided_at`.
pub async fn decided_approvals_since<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    decided_at: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<ApprovalRequest>> {
    sqlx::query_as(r#"SELECT id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at FROM approval_requests WHERE run_id = $1 AND decided_at > $2 ORDER BY decided_at"#)
        .bind(run_id)
        .bind(decided_at)
        .fetch_all(db)
        .await
}

/// EndOpenTurn: ends the run's open turns.
pub async fn end_open_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    exit_code: Option<i32>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE run_turns SET ended_at = now(), exit_code = $2 WHERE run_id = $1 AND ended_at IS NULL"#)
        .bind(run_id)
        .bind(exit_code)
        .execute(db)
        .await?;
    Ok(())
}

/// ExpireApprovalByID: expires one request if still pending.
pub async fn expire_approval_by_id<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE approval_requests SET state = 'expired' WHERE id = $1 AND state = 'pending'"#,
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// ExpireLiveToolApprovals: expires the run's pending live tool approval
/// cards (each held open by a harness hook during a turn). Called as a turn
/// settles: nothing can act on them after it, e.g. when the server restarted
/// mid-wait. Returns how many it expired.
pub async fn expire_live_tool_approvals<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        r#"UPDATE approval_requests SET state = 'expired' WHERE run_id = $1 AND state = 'pending' AND risk_summary = $2"#,
    )
    .bind(run_id)
    .bind(crate::policy::tool::LIVE_TOOL_APPROVAL_RISK)
    .execute(db)
    .await?
    .rows_affected())
}

/// ExpireRunApprovals: expires the run's pending requests.
pub async fn expire_run_approvals<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE approval_requests SET state = 'expired' WHERE run_id = $1 AND state = 'pending'"#,
    )
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}

/// GetApproval: one request in a workspace.
pub async fn get_approval<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"SELECT id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at FROM approval_requests WHERE id = $1 AND workspace_id = $2"#)
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// GetRun: one run in a workspace.
pub async fn get_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(r#"SELECT id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, assigned_node_id, chat_tool_names FROM runs WHERE id = $1 AND workspace_id = $2"#)
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// A [`learning_runs_meta`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LearningRunsMetaRow {
    pub run_id: Uuid,
    pub title: String,
}

/// LearningRunsMeta: the course topic of each of the runs a course started.
pub async fn learning_runs_meta<'e>(
    db: impl PgExecutor<'e>,
    run_ids: &[Uuid],
) -> sqlx::Result<Vec<LearningRunsMetaRow>> {
    sqlx::query_as(
        r#"SELECT lr.run_id, l.topic AS title
FROM learning_runs lr
JOIN learning_courses l ON l.id = lr.course_id
JOIN chat_sessions c ON c.id = l.chat_id AND c.workspace_id = l.workspace_id
WHERE lr.run_id = ANY($1::uuid[])"#,
    )
    .bind(run_ids)
    .fetch_all(db)
    .await
}

/// ListApprovalsForRun: the run's requests, oldest first.
pub async fn list_approvals_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<ApprovalRequest>> {
    sqlx::query_as(r#"SELECT id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at FROM approval_requests WHERE run_id = $1 ORDER BY created_at"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// ListLatestRunEvents: the run's last 1000 events plus every earlier subagent
/// lifecycle event, in order.
///
/// Turns with several subagent waves run past 1000 events, and a lane needs its
/// queued/finished events to be drawn at all. They are a few small rows per job,
/// so keeping them past the cap costs little.
pub async fn list_latest_run_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<RunEvent>> {
    sqlx::query_as(r#"WITH recent AS (
    SELECT id, run_id, seq, type, payload, at FROM run_events WHERE run_id = $1 ORDER BY seq DESC LIMIT 1000
)
SELECT id, run_id, seq, type, payload, at FROM (
    SELECT id, run_id, seq, type, payload, at FROM recent
    UNION ALL
    SELECT id, run_id, seq, type, payload, at FROM run_events
    WHERE run_id = $1 AND type = 'lifecycle' AND payload ? 'subagent_id'
      AND seq < (SELECT min(seq) FROM recent)
) windowed
ORDER BY seq ASC"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// Runs parked on a mockup review.
pub async fn list_mockup_waiting_runs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<Run>> {
    sqlx::query_as(r#"SELECT r.id, r.workspace_id, r.agent_id, r.mode, r.state, r.wait_reason, r.resolved_spec, r.definition_version_id, r.harness, r.model, r.harness_session_id, r.outcome, r.tool_calls, r.input_tokens, r.output_tokens, r.cost_usd_micros, r.cost_source, r.started_at, r.ended_at, r.created_at, r.updated_at, r.dispatched_by_user_id, r.runner_id, r.workspace_volume, r.idle_turns, r.purpose, r.setup_ms, r.harness_ms, r.hold_until, r.hold_started_at, r.hold_attempts, r.hold_reset_known, r.checkpoint_branch, r.checkpoint_at, r.checkpoint_error, r.workspace_host_path, r.execution_token, r.execution_expires_at, r.context_tokens, r.report, r.rollover_requested, r.chat_tool_names, r.assigned_node_id FROM runs r
WHERE r.workspace_id = $1 AND r.state = 'waiting' AND r.wait_reason = 'mockup_review'"#)
        .bind(workspace_id)
        .fetch_all(db)
        .await
}

/// ListPendingApprovalsForChat: the chat's pending requests, oldest first.
pub async fn list_pending_approvals_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ApprovalRequest>> {
    sqlx::query_as(r#"SELECT id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at FROM approval_requests WHERE chat_id = $1::uuid AND state = 'pending' ORDER BY created_at, id"#)
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// ListRunEvents: up to 1000 of the run's events after `seq`.
pub async fn list_run_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    seq: i64,
) -> sqlx::Result<Vec<RunEvent>> {
    sqlx::query_as(r#"SELECT id, run_id, seq, type, payload, at FROM run_events WHERE run_id = $1 AND seq > $2 ORDER BY seq LIMIT 1000"#)
        .bind(run_id)
        .bind(seq)
        .fetch_all(db)
        .await
}

/// ListRunEventsSince: the run's last 1000 events at or after `at` plus every
/// earlier subagent lifecycle event at or after `at`, in order (see
/// [`list_latest_run_events`] for why).
pub async fn list_run_events_since<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    at: DateTime<Utc>,
) -> sqlx::Result<Vec<RunEvent>> {
    sqlx::query_as(r#"WITH recent AS (
    SELECT id, run_id, seq, type, payload, at FROM run_events WHERE run_id = $1 AND at >= $2 ORDER BY seq DESC LIMIT 1000
)
SELECT id, run_id, seq, type, payload, at FROM (
    SELECT id, run_id, seq, type, payload, at FROM recent
    UNION ALL
    SELECT id, run_id, seq, type, payload, at FROM run_events
    WHERE run_id = $1 AND at >= $2 AND type = 'lifecycle' AND payload ? 'subagent_id'
      AND seq < (SELECT min(seq) FROM recent)
) windowed
ORDER BY seq ASC"#)
        .bind(run_id)
        .bind(at)
        .fetch_all(db)
        .await
}

/// ListRuns' parameters.
#[derive(Debug, Clone, Default)]
pub struct ListRunsParams {
    pub workspace_id: Uuid,
    pub states: Vec<String>,
    pub agent_id: Option<Uuid>,
    pub purpose: Option<String>,
    pub hide_chat: bool,
    pub exclude_idle_chat: bool,
    pub skip: i32,
}

/// Runs for the Runs index and live monitors.
/// `hide_chat` leaves out Personal Assistant chat and Space Coordinator runs;
/// `exclude_idle_chat` omits warm chat/coordinator segments sitting idle between turns
/// (`state = 'waiting'` and `wait_reason` is `'human_reply'` or `NULL`).
pub async fn list_runs<'e>(db: impl PgExecutor<'e>, p: &ListRunsParams) -> sqlx::Result<Vec<Run>> {
    sqlx::query_as(r#"SELECT r.id, r.workspace_id, r.agent_id, r.mode, r.state, r.wait_reason, r.resolved_spec, r.definition_version_id, r.harness, r.model, r.harness_session_id, r.outcome, r.tool_calls, r.input_tokens, r.output_tokens, r.cost_usd_micros, r.cost_source, r.started_at, r.ended_at, r.created_at, r.updated_at, r.dispatched_by_user_id, r.runner_id, r.workspace_volume, r.idle_turns, r.purpose, r.setup_ms, r.harness_ms, r.hold_until, r.hold_started_at, r.hold_attempts, r.hold_reset_known, r.checkpoint_branch, r.checkpoint_at, r.checkpoint_error, r.workspace_host_path, r.execution_token, r.execution_expires_at, r.context_tokens, r.report, r.rollover_requested, r.chat_tool_names, r.assigned_node_id FROM runs r
WHERE r.workspace_id = $1
  AND r.state = ANY($2::text[])
  AND ($3::uuid IS NULL OR r.agent_id = $3)
  AND ($4::text IS NULL OR r.purpose = $4)
  AND (NOT $5::bool OR r.purpose NOT IN ('chat', 'space_coordinator'))
  AND (NOT $6::bool OR NOT (r.purpose IN ('chat', 'space_coordinator') AND r.state = 'waiting' AND COALESCE(r.wait_reason, 'human_reply') = 'human_reply'))
ORDER BY r.started_at DESC, r.id DESC
LIMIT 51 OFFSET $7::int"#)
        .bind(p.workspace_id)
        .bind(&p.states)
        .bind(p.agent_id)
        .bind(&p.purpose)
        .bind(p.hide_chat)
        .bind(p.exclude_idle_chat)
        .bind(p.skip)
        .fetch_all(db)
        .await
}

/// ListTurns: the run's turns in order.
pub async fn list_turns<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<Vec<RunTurn>> {
    sqlx::query_as(r#"SELECT id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken FROM run_turns WHERE run_id = $1 ORDER BY seq"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// LockApproval: one request in a workspace, locked `FOR UPDATE`.
pub async fn lock_approval<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"SELECT id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at FROM approval_requests WHERE id = $1 AND workspace_id = $2 FOR UPDATE"#)
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// LockRun: one run, locked `FOR UPDATE`.
pub async fn lock_run<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(r#"SELECT id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id FROM runs WHERE id = $1 FOR UPDATE"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// MarkApprovalExecuted: records an approved request's result, once.
pub async fn mark_approval_executed<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    result: Option<&serde_json::Value>,
) -> sqlx::Result<Option<ApprovalRequest>> {
    sqlx::query_as(r#"UPDATE approval_requests SET executed_at = now(), result = $2
WHERE id = $1 AND state = 'approved' AND executed_at IS NULL RETURNING id, workspace_id, run_id, agent_id, scope, action_summary, action_detail, risk_summary, state, decided_by_user_id, decided_at, decision_note, executed_at, result, created_at, chat_id, risk_flags, explanation, explanation_model, explanation_state, explanation_claimed_at"#)
        .bind(id)
        .bind(result)
        .fetch_optional(db)
        .await
}

/// MarkTurnSpoken: the turn's reply was read aloud.
pub async fn mark_turn_spoken<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE run_turns SET spoken = true WHERE id = $1"#)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// RecentRunTurnTriggers: the triggers of the run's last 10 turns up to
/// `seq`, newest first.
pub async fn recent_run_turn_triggers<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    seq: i32,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        r#"SELECT trigger FROM run_turns
WHERE run_id = $1 AND seq <= $2
ORDER BY seq DESC
LIMIT 10"#,
    )
    .bind(run_id)
    .bind(seq)
    .fetch_all(db)
    .await
}

/// Nothing ran (e.g. the secret was missing): the approval can be used again.
pub async fn release_approval_execution<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE approval_requests SET executed_at = NULL WHERE id = $1 AND result IS NULL"#,
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// A [`research_runs_meta`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ResearchRunsMetaRow {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub title: String,
}

/// ResearchRunsMeta: the research job (and its chat) of each of the runs.
pub async fn research_runs_meta<'e>(
    db: impl PgExecutor<'e>,
    run_ids: &[Uuid],
) -> sqlx::Result<Vec<ResearchRunsMetaRow>> {
    sqlx::query_as(
        r#"SELECT t.run_id, c.id AS chat_id, j.title
FROM research_tasks t
JOIN research_jobs j ON j.id = t.job_id
JOIN chat_sessions c ON c.id = j.chat_id AND c.workspace_id = j.workspace_id
WHERE t.run_id = ANY($1::uuid[])"#,
    )
    .bind(run_ids)
    .fetch_all(db)
    .await
}

/// A [`run_efficiency_events`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunEfficiencyEventsRow {
    pub seq: i64,
    pub r#type: String,
    pub at: DateTime<Utc>,
    pub state: String,
    pub call_id: String,
    pub tool: String,
    pub command: String,
    pub file_path: String,
    pub context_tokens: i64,
    pub instruction_bytes: i64,
}

/// The main agent's tool calls and results plus setup lifecycle events, slim:
/// what get_run's efficiency summary is computed from.
pub async fn run_efficiency_events<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<RunEfficiencyEventsRow>> {
    sqlx::query_as(
        r#"SELECT seq, type, at,
  coalesce(payload->>'state', '')::text AS state,
  coalesce(payload->>'id', '')::text AS call_id,
  coalesce(payload->>'tool', '')::text AS tool,
  coalesce(payload->'input'->>'command', '')::text AS command,
  coalesce(payload->'input'->>'file_path', '')::text AS file_path,
  coalesce((payload->>'context_tokens')::bigint, 0)::bigint AS context_tokens,
  coalesce((payload->>'instruction_bytes')::bigint, 0)::bigint AS instruction_bytes
FROM run_events
WHERE run_id = $1 AND type IN ('lifecycle', 'tool_call', 'tool_result')
  AND coalesce((payload->>'subagent')::boolean, false) = false
ORDER BY seq"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// The review verdict ("" if none) a delegated run reported when it completed.
pub async fn run_verdict<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(r#"SELECT coalesce(payload->>'verdict', '')::text AS verdict FROM run_events WHERE run_id = $1 AND type = 'lifecycle' AND payload->>'state' = 'completed' ORDER BY seq DESC LIMIT 1"#)
        .bind(run_id)
        .fetch_optional(db)
        .await
}

/// SetAgentStatus: sets an agent's status.
pub async fn set_agent_status<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    status: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE agents SET status = $2 WHERE id = $1"#)
        .bind(id)
        .bind(status)
        .execute(db)
        .await?;
    Ok(())
}

/// SetApprovalResult: sets a request's result.
pub async fn set_approval_result<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    result: Option<&serde_json::Value>,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE approval_requests SET result = $2 WHERE id = $1"#)
        .bind(id)
        .bind(result)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunChatTools: the chat tool names the run was offered.
pub async fn set_run_chat_tools<'e>(
    db: impl PgExecutor<'e>,
    names: &[String],
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE runs SET chat_tool_names = $1::text[] WHERE id = $2"#)
        .bind(names)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Same-harness effort switch: keeps the session id and workspace. An empty
/// effort removes the option so the harness uses its own default.
pub async fn set_run_effort<'e>(
    db: impl PgExecutor<'e>,
    effort: &str,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE runs SET resolved_spec = CASE WHEN $1::text = ''
  THEN resolved_spec #- '{harness_options,effort}'
  ELSE jsonb_set(resolved_spec, '{harness_options}', coalesce(resolved_spec->'harness_options', '{}'::jsonb) || jsonb_build_object('effort', $1::text))
  END
WHERE id = $2"#)
        .bind(effort)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Same-harness model switch: keeps the session id and workspace.
pub async fn set_run_model<'e>(db: impl PgExecutor<'e>, model: &str, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE runs SET model = $1::text,
  resolved_spec = jsonb_set(resolved_spec, '{model}', to_jsonb($1::text))
WHERE id = $2"#,
    )
    .bind(model)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// A chat segment's capabilities refreshed in place: the CLI session and
/// workspace stay, the next invocation reads the new spec.
pub async fn set_run_spec<'e>(
    db: impl PgExecutor<'e>,
    resolved_spec: &serde_json::Value,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE runs SET resolved_spec = $1 WHERE id = $2"#)
        .bind(resolved_spec)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunState: moves a run to `state`, ending it when terminal.
pub async fn set_run_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    wait_reason: Option<&str>,
    outcome: Option<&str>,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(r#"UPDATE runs SET state = $2, wait_reason = $3,
  ended_at = CASE WHEN $2 IN ('completed', 'failed', 'cancelled') THEN now() ELSE ended_at END,
  outcome = coalesce($4, outcome)
WHERE id = $1 RETURNING id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id"#)
        .bind(id)
        .bind(state)
        .bind(wait_reason)
        .bind(outcome)
        .fetch_optional(db)
        .await
}

/// SetTurnEffortReasons: why the turn's effort was chosen.
pub async fn set_turn_effort_reasons<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    reasons: &[String],
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE run_turns SET effort_reasons = $2::text[] WHERE id = $1"#)
        .bind(id)
        .bind(reasons)
        .execute(db)
        .await?;
    Ok(())
}

/// Managed turns wait for the runner (pending); unmanaged turns are records.
/// The turn keeps the run's current effort: a later turn may change the spec's.
/// effort_level is the level an automatic chat aimed for. A message ('comment')
/// turn sets its own; a resume or follow-up runs on at the previous turn's.
/// A turn started here continues work on its run and so keeps the run's
/// isolation (`harness_options.isolation`): a chat's backend is only chosen
/// when `Service::start_chat_turn` picks or starts a segment.
pub async fn start_turn<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    trigger: &str,
    input_message: &str,
    effort_level: Option<&str>,
) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(r#"INSERT INTO run_turns (run_id, seq, trigger, input_message, status, effort, effort_level)
VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM run_turns WHERE run_id = $1), $2, $3,
  CASE WHEN (SELECT mode FROM runs WHERE id = $1) = 'managed' THEN 'pending' ELSE 'done' END,
  (SELECT resolved_spec->'harness_options'->>'effort' FROM runs WHERE id = $1),
  CASE WHEN $2 = 'comment' THEN $4::text
    ELSE coalesce($4::text, (SELECT effort_level FROM run_turns WHERE run_id = $1 ORDER BY seq DESC LIMIT 1)) END)
RETURNING id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken"#)
        .bind(run_id)
        .bind(trigger)
        .bind(input_message)
        .bind(effort_level)
        .fetch_optional(db)
        .await
}

/// A [`workflow_runs_meta`] row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct WorkflowRunsMetaRow {
    pub run_id: Uuid,
    pub chat_id: Uuid,
    pub title: String,
}

/// WorkflowRunsMeta: the workflow run (and its chat) each of the runs is a
/// step of.
pub async fn workflow_runs_meta<'e>(
    db: impl PgExecutor<'e>,
    run_ids: &[Uuid],
) -> sqlx::Result<Vec<WorkflowRunsMetaRow>> {
    sqlx::query_as(
        r#"SELECT s.agent_run_id::uuid AS run_id, r.chat_id, r.name AS title
FROM workflow_steps s
JOIN workflow_runs r ON r.id = s.run_id
WHERE s.agent_run_id = ANY($1::uuid[])"#,
    )
    .bind(run_ids)
    .fetch_all(db)
    .await
}

#[cfg(test)]
#[path = "runs_tests.rs"]
mod tests;
