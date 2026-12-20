//! The runner: queue, turns, heartbeats, PR sync.
//! Plus the per-workspace runner settings and the run bookkeeping the runner
//! writes as a run progresses.

use super::models::{LearningCourse, Run, RunTurn, Runner};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// The columns of a `runs` row, in table order (sqlc's expansion of `*`).
const RUN_COLUMNS: &str = "id, workspace_id, agent_id, mode, state, wait_reason, resolved_spec, definition_version_id, harness, model, harness_session_id, outcome, tool_calls, input_tokens, output_tokens, cost_usd_micros, cost_source, started_at, ended_at, created_at, updated_at, dispatched_by_user_id, runner_id, workspace_volume, idle_turns, purpose, setup_ms, harness_ms, hold_until, hold_started_at, hold_attempts, hold_reset_known, checkpoint_branch, checkpoint_at, checkpoint_error, workspace_host_path, execution_token, execution_expires_at, context_tokens, report, rollover_requested, chat_tool_names, assigned_node_id";

/// The columns of a `run_turns` row, in table order.
const TURN_COLUMNS: &str = "id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, status, process_started_at, log_key, usage, effort, effort_level, effort_reasons, execution_token, execution_expires_at, spoken";

/// A run id with its workspace (sqlc's `AbandonedChatCancellationsRow` and
/// `IdleChatRunsRow`, which have the same shape).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RunWorkspaceRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
}

/// AbandonedChatCancellations: paused chat runs whose execution lease
/// lapsed (or whose owner is this runner, none, or a dead runner).
pub async fn abandoned_chat_cancellations<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<Vec<RunWorkspaceRow>> {
    sqlx::query_as(
        r#"SELECT r.id, r.workspace_id FROM runs r JOIN chat_sessions c ON c.current_run_id = r.id
WHERE r.purpose IN ('chat', 'space_coordinator') AND r.state = 'paused'
  AND (r.execution_expires_at IS NULL OR r.execution_expires_at <= now())
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.execution_expires_at > now())
  AND (r.execution_token IS NOT NULL
    OR EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.execution_token IS NOT NULL)
    OR r.runner_id = $1 OR r.runner_id IS NULL
    OR r.runner_id NOT IN (SELECT id FROM runners WHERE heartbeat_at > now() - interval '45 seconds'))
"#,
    )
    .bind(runner_id)
    .fetch_all(db)
    .await
}

/// ClaimPendingTurn: the next turn to execute: a pending turn of a running
/// managed run whose previous turn has exited (a reply can arrive while the
/// agent is still ending its turn; one process per workspace at a time).
///
/// Enforces sticky runner/node affinity for warm sessions: while the owning
/// `assigned_node_id` (or `runner_id`) is healthy and eligible (heartbeat <45s
/// old, not `draining`, not `revoked`, and not `ac_only` while on `battery`),
/// only that owner may claim the turn. Once the owner goes stale or enters
/// `draining` / battery-paused state, another healthy runner/node may fail
/// over and rebind ownership atomically.
pub async fn claim_pending_turn<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
    execution_token: Option<Uuid>,
    execution_expires_at: Option<DateTime<Utc>>,
) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"WITH candidate AS (
  SELECT t.id, t.run_id
  FROM run_turns t
  JOIN runs r ON r.id = t.run_id
  WHERE t.status = 'pending'
    AND r.mode = 'managed'
    AND r.state = 'running'
    AND (r.execution_expires_at IS NULL OR r.execution_expires_at <= now())
    -- Host and contained turns go only to an enrolled host node through
    -- the node scheduler, never to a legacy runner.
    AND lower(btrim(coalesce(r.resolved_spec->'harness_options'->>'isolation', ''))) NOT IN ('host', 'contained')
    AND NOT EXISTS (
      SELECT 1 FROM run_turns b
      WHERE b.run_id = t.run_id
        AND (b.status = 'running' OR b.execution_expires_at > now())
    )
    AND NOT EXISTS (
      SELECT 1 FROM runner_nodes self_nd
      WHERE self_nd.id = $1::text
        AND (
          self_nd.revoked_at IS NOT NULL
          OR self_nd.state = 'draining'
          OR (self_nd.ac_only AND self_nd.power_state = 'battery')
        )
    )
    AND (
      coalesce(r.assigned_node_id, r.runner_id) IS NULL
      OR coalesce(r.assigned_node_id, r.runner_id) = $1::text
      OR (
        NOT EXISTS (
          SELECT 1 FROM runner_nodes nd
          WHERE nd.id = coalesce(r.assigned_node_id, r.runner_id)
            AND nd.revoked_at IS NULL
            AND nd.state <> 'draining'
            AND NOT (nd.ac_only AND nd.power_state = 'battery')
            AND nd.last_heartbeat_at > now() - interval '45 seconds'
        )
        AND NOT EXISTS (
          SELECT 1 FROM runners rn
          WHERE rn.id = coalesce(r.assigned_node_id, r.runner_id)
            AND rn.heartbeat_at > now() - interval '45 seconds'
            AND NOT EXISTS (
              SELECT 1 FROM runner_nodes nd2
              WHERE nd2.id = rn.id
                AND (
                  nd2.revoked_at IS NOT NULL
                  OR nd2.state = 'draining'
                  OR (nd2.ac_only AND nd2.power_state = 'battery')
                  OR nd2.last_heartbeat_at IS NULL
                  OR nd2.last_heartbeat_at <= now() - interval '45 seconds'
                )
            )
        )
      )
    )
  ORDER BY t.seq
  FOR UPDATE OF t, r SKIP LOCKED
  LIMIT 1
),
claimed AS (
  UPDATE run_turns t
  SET status = 'running',
      process_started_at = now(),
      execution_token = $2,
      execution_expires_at = $3,
      leased_node_id = NULL,
      node_lease_id = NULL
  FROM candidate c
  WHERE t.id = c.id AND t.status = 'pending'
  RETURNING t.id, t.run_id, t.seq, t.trigger, t.input_message, t.started_at, t.ended_at, t.exit_code, t.status, t.process_started_at, t.log_key, t.usage, t.effort, t.effort_level, t.effort_reasons, t.execution_token, t.execution_expires_at, t.spoken
),
rebound AS (
  UPDATE runs r
  SET runner_id = $1::text,
      assigned_node_id = CASE
        WHEN EXISTS (SELECT 1 FROM runner_nodes nd WHERE nd.id = $1::text) THEN $1::text
        ELSE NULL
      END
  FROM claimed c
  WHERE r.id = c.run_id
    AND $1::text IS NOT NULL
    AND (
      r.runner_id IS DISTINCT FROM $1::text
      OR (
        r.assigned_node_id IS DISTINCT FROM $1::text
        AND (
          r.assigned_node_id IS NOT NULL
          OR EXISTS (SELECT 1 FROM runner_nodes nd WHERE nd.id = $1::text)
        )
      )
    )
)
SELECT {TURN_COLUMNS} FROM claimed
"#
    )))
    .bind(runner_id)
    .bind(execution_token)
    .bind(execution_expires_at)
    .fetch_optional(db)
    .await
}

/// SetRunAssignedNode: binds or clears the compute node assigned to a run.
pub async fn set_run_assigned_node<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    assigned_node_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET assigned_node_id = $2 WHERE id = $1")
        .bind(id)
        .bind(assigned_node_id)
        .execute(db)
        .await?;
    Ok(())
}

/// ClaimQueuedRun: the oldest queued run whose agent has a free slot
/// (max_concurrency from the frozen definition; waiting runs don't hold a
/// slot).
pub async fn claim_queued_run<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
    execution_token: Option<Uuid>,
    execution_expires_at: Option<DateTime<Utc>>,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"UPDATE runs SET state = 'starting', runner_id = $1,
  execution_token = $2, execution_expires_at = $3
WHERE id = (
  SELECT r.id FROM runs r
  WHERE r.state = 'queued'
    AND (r.purpose IN ('chat', 'space_coordinator') OR (SELECT count(*) FROM runs o WHERE o.agent_id = r.agent_id AND o.purpose NOT IN ('chat', 'space_coordinator') AND o.state IN ('starting', 'running'))
        < greatest(coalesce((r.resolved_spec->>'max_concurrency')::int, 1), 1))
  -- Research waits behind every other kind of run.
  ORDER BY r.purpose IN ('research', 'workflow', 'learning'), r.started_at
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
RETURNING {RUN_COLUMNS}
"#
    )))
    .bind(runner_id)
    .bind(execution_token)
    .bind(execution_expires_at)
    .fetch_optional(db)
    .await
}

/// ClearRunHold: a turn got past the limit: the next hold is a new episode.
pub async fn clear_run_hold<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET hold_until = NULL, hold_started_at = NULL, hold_attempts = 0, hold_reset_known = false
WHERE id = $1 AND hold_started_at IS NOT NULL",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// DeleteRunner.
pub async fn delete_runner<'e>(db: impl PgExecutor<'e>, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM runners WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// DropPendingTurns: a run that ended can't execute queued turns.
pub async fn drop_pending_turns<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE run_turns SET status = 'done', ended_at = coalesce(ended_at, now()) WHERE run_id = $1 AND status = 'pending'",
    )
    .bind(run_id)
    .execute(db)
    .await?;
    Ok(())
}

/// DueHeldRuns: held runs to resume now, or to fail because they have been
/// held too long.
pub async fn due_held_runs<'e>(
    db: impl PgExecutor<'e>,
    expired_before: DateTime<Utc>,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM runs
WHERE state = 'waiting_for_quota' AND (hold_until <= now() OR hold_started_at <= $1::timestamptz)
ORDER BY hold_until LIMIT 50",
    )
    .bind(expired_before)
    .fetch_all(db)
    .await
}

/// An ended run whose workspace is eligible for cleanup.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EndedRunWorkspace {
    pub id: Uuid,
    /// True when checkpoint retries have exceeded the configured TTL and the
    /// runner should emit `checkpoint_abandoned` and reclaim the workspace.
    pub checkpoint_abandoned: bool,
}

/// Minimal run state needed by the orphan directory reconciler in `sweep_gc`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RunDiskState {
    pub id: Uuid,
    pub state: String,
    pub workspace_volume: Option<String>,
    pub has_running_turn: bool,
}

/// An idle chat or failed/cancelled run whose workspace may be evicted under a
/// `RUNNER_MAX_RUNS_DISK_GB` disk budget cap.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BudgetEvictableRun {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub purpose: String,
    pub state: String,
}

/// EndedRunsWithWorkspace: workspaces of runs that completed while no turn
/// was running; the runner removes them. Failed and cancelled runs keep
/// theirs (unpushed work), except chat runs: their scratch workspace never
/// holds work worth keeping.
pub async fn ended_runs_with_workspace<'e>(
    db: impl PgExecutor<'e>,
    skip: &[Uuid],
) -> sqlx::Result<Vec<Uuid>> {
    let rows = ended_runs_with_workspace_policy(db, skip, None, None).await?;
    Ok(rows.into_iter().map(|r| r.id).collect())
}

/// Like [`ended_runs_with_workspace`], plus optional bounded retention for
/// failed/cancelled non-chat runs (`failed_before`) and a retry cap for stuck
/// checkpoints (`checkpoint_abandon_before`). It doesn't require
/// `runs.workspace_volume` (Node Link microVM runs never set it): the sweeper
/// asks the backend whether each run still has a workspace.
pub async fn ended_runs_with_workspace_policy<'e>(
    db: impl PgExecutor<'e>,
    skip: &[Uuid],
    failed_before: Option<DateTime<Utc>>,
    checkpoint_abandon_before: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<EndedRunWorkspace>> {
    ended_runs_with_workspace_filtered(db, skip, None, failed_before, checkpoint_abandon_before)
        .await
}

/// Like [`ended_runs_with_workspace_policy`], limited to `on_disk`: the run
/// directories a host's storage actually holds. Without
/// `runs.workspace_volume` to say which runs still have a workspace, this
/// keeps the sweep proportional to what is on disk rather than to every run
/// that ever ended.
pub async fn ended_runs_with_workspace_on_disk<'e>(
    db: impl PgExecutor<'e>,
    skip: &[Uuid],
    on_disk: &[Uuid],
    failed_before: Option<DateTime<Utc>>,
    checkpoint_abandon_before: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<EndedRunWorkspace>> {
    ended_runs_with_workspace_filtered(
        db,
        skip,
        Some(on_disk),
        failed_before,
        checkpoint_abandon_before,
    )
    .await
}

async fn ended_runs_with_workspace_filtered<'e>(
    db: impl PgExecutor<'e>,
    skip: &[Uuid],
    on_disk: Option<&[Uuid]>,
    failed_before: Option<DateTime<Utc>>,
    checkpoint_abandon_before: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<EndedRunWorkspace>> {
    sqlx::query_as(
        r#"SELECT r.id,
  ($3::timestamptz IS NOT NULL
    AND r.checkpoint_error IS NOT NULL
    AND coalesce(
      (SELECT min(e.at) FROM run_events e
        WHERE e.run_id = r.id AND e.type = 'lifecycle' AND e.payload->>'state' = 'checkpoint_failed'
          AND e.at > coalesce((SELECT max(t.started_at) FROM run_turns t WHERE t.run_id = r.id), '-infinity')),
      'infinity') <= $3::timestamptz) AS checkpoint_abandoned
FROM runs r
WHERE (
    r.state = 'completed'
    OR (r.purpose IN ('chat', 'space_coordinator') AND r.state IN ('failed', 'cancelled'))
    OR ($2::timestamptz IS NOT NULL
        AND r.state IN ('failed', 'cancelled')
        AND coalesce(r.ended_at, r.updated_at, r.created_at) <= $2::timestamptz)
  )
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.status = 'running')
  AND r.id <> ALL($1::uuid[]) -- workspaces on another backend
  AND ($4::uuid[] IS NULL OR r.id = ANY($4::uuid[])) -- only what this host holds
  -- A checkpoint that kept the workspace (files it can't save) keeps it until
  -- the next turn: retrying would only log `workspace_kept` again. One kept
  -- only for `lost+found` (an ext4 disk's root, which the stray-file check
  -- now ignores) is retried, so the disks it pinned are reclaimed.
  AND NOT EXISTS (SELECT 1 FROM run_events e
    WHERE e.run_id = r.id AND e.type = 'lifecycle' AND e.payload->>'state' = 'workspace_kept'
      AND e.payload->'files' IS DISTINCT FROM '["lost+found"]'::jsonb
      AND e.at > coalesce((SELECT max(t.started_at) FROM run_turns t WHERE t.run_id = r.id), '-infinity'))
  -- Work too big to checkpoint fails the same way until it changes: wait for
  -- a turn after the last failure (engine::checkpoint::CHECKPOINT_TOO_LARGE),
  -- unless the stuck-checkpoint retry cap has elapsed.
  AND NOT (strpos(coalesce(r.checkpoint_error, ''), 'checkpoint too large:') > 0
    AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.started_at > coalesce(
      (SELECT max(e.at) FROM run_events e
        WHERE e.run_id = r.id AND e.type = 'lifecycle' AND e.payload->>'state' = 'checkpoint_failed'),
      '-infinity'))
    AND NOT ($3::timestamptz IS NOT NULL
      AND coalesce(
        (SELECT min(e.at) FROM run_events e
          WHERE e.run_id = r.id AND e.type = 'lifecycle' AND e.payload->>'state' = 'checkpoint_failed'
            AND e.at > coalesce((SELECT max(t.started_at) FROM run_turns t WHERE t.run_id = r.id), '-infinity')),
        'infinity') <= $3::timestamptz))
ORDER BY r.checkpoint_error IS NOT NULL -- a stuck checkpoint must not starve the rest
LIMIT 100
"#,
    )
    .bind(skip)
    .bind(failed_before)
    .bind(checkpoint_abandon_before)
    .bind(on_disk)
    .fetch_all(db)
    .await
}

/// Batch-fetches DB state for a list of run UUIDs observed on disk under
/// `StateDir/runs/`, used by `sweep_gc`'s orphan reconciler.
pub async fn get_run_disk_states<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<RunDiskState>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        r#"SELECT r.id, r.state, r.workspace_volume,
  EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.status = 'running') AS has_running_turn
FROM runs r
WHERE r.id = ANY($1::uuid[])"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// Lists workspaces eligible for physical disk-budget eviction among
/// `on_disk` (the run directories found under `StateDir/runs/`): oldest idle
/// chat segments first, followed by oldest failed/cancelled non-chat runs.
/// Runs with an active turn are never returned. It doesn't require
/// `runs.workspace_volume`: Node Link microVM runs never set it.
pub async fn list_budget_evictable_runs<'e>(
    db: impl PgExecutor<'e>,
    skip: &[Uuid],
    on_disk: &[Uuid],
) -> sqlx::Result<Vec<BudgetEvictableRun>> {
    sqlx::query_as(
        r#"SELECT r.id, r.workspace_id, r.purpose, r.state
FROM runs r
WHERE r.id = ANY($2::uuid[])
  AND r.id <> ALL($1::uuid[])
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.status = 'running')
  AND (
    (r.purpose IN ('chat', 'space_coordinator') AND r.state = 'waiting')
    OR r.state IN ('failed', 'cancelled')
  )
ORDER BY
  CASE WHEN r.purpose IN ('chat', 'space_coordinator') AND r.state = 'waiting' THEN 0 ELSE 1 END,
  coalesce(r.ended_at, r.updated_at, r.created_at) ASC
LIMIT 500"#,
    )
    .bind(skip)
    .bind(on_disk)
    .fetch_all(db)
    .await
}

/// FinishTurn.
pub async fn finish_turn<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    exit_code: Option<i32>,
    log_key: Option<&str>,
    usage: &serde_json::Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE run_turns SET status = 'done', ended_at = coalesce(ended_at, now()), exit_code = coalesce(exit_code, $2),
  log_key = $3, usage = $4
WHERE id = $1",
    )
    .bind(id)
    .bind(exit_code)
    .bind(log_key)
    .bind(usage)
    .execute(db)
    .await?;
    Ok(())
}

/// GetTurn.
pub async fn get_turn<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TURN_COLUMNS} FROM run_turns WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// HasPendingTurn.
pub async fn has_pending_turn<'e>(db: impl PgExecutor<'e>, run_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM run_turns WHERE run_id = $1 AND status = 'pending')::bool",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
}

/// Parameters of [`heartbeat`].
#[derive(Debug, Clone, PartialEq)]
pub struct HeartbeatParams {
    pub id: String,
    pub backend: String,
    pub max_concurrent: i32,
    pub running: i32,
    pub version: String,
    pub host_workspaces_dir: String,
    /// NULL keeps the stored stats (`'{}'` for a new runner).
    pub cache_stats: Option<serde_json::Value>,
}

/// Heartbeat: registers the runner or refreshes its row.
pub async fn heartbeat<'e>(db: impl PgExecutor<'e>, p: &HeartbeatParams) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO runners (id, backend, max_concurrent, running, version, host_workspaces_dir, cache_stats)
VALUES ($1, $2, $3, $4, $5, $6, COALESCE($7::jsonb, '{}'::jsonb))
ON CONFLICT (id) DO UPDATE SET backend = EXCLUDED.backend, max_concurrent = EXCLUDED.max_concurrent,
  running = EXCLUDED.running, version = EXCLUDED.version, host_workspaces_dir = EXCLUDED.host_workspaces_dir,
  cache_stats = COALESCE($7::jsonb, runners.cache_stats),
  heartbeat_at = now()",
    )
    .bind(&p.id)
    .bind(&p.backend)
    .bind(p.max_concurrent)
    .bind(p.running)
    .bind(&p.version)
    .bind(&p.host_workspaces_dir)
    .bind(&p.cache_stats)
    .execute(db)
    .await?;
    Ok(())
}

/// HoldRun: holds a run at a provider limit. The first hold of an episode
/// starts the max-hold clock; later ones keep it.
pub async fn hold_run<'e>(
    db: impl PgExecutor<'e>,
    hold_until: Option<DateTime<Utc>>,
    hold_reset_known: bool,
    id: Uuid,
) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runs SET state = 'waiting_for_quota', wait_reason = NULL, hold_until = $1,
  hold_reset_known = $2, hold_attempts = hold_attempts + 1,
  hold_started_at = coalesce(hold_started_at, now())
WHERE id = $3 RETURNING {RUN_COLUMNS}"
    )))
    .bind(hold_until)
    .bind(hold_reset_known)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// HostFolderWorkspaces.
pub async fn host_folder_workspaces<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<bool>> {
    sqlx::query_scalar("SELECT host_folder_workspaces FROM workspaces WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// IdleChatRuns: chat segments waiting on the person with no activity since
/// the cutoff and no turn queued or running; the runner ends them so their
/// workspace is freed.
pub async fn idle_chat_runs<'e>(
    db: impl PgExecutor<'e>,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<Vec<RunWorkspaceRow>> {
    sqlx::query_as(
        "SELECT r.id, r.workspace_id FROM runs r
WHERE r.purpose IN ('chat', 'space_coordinator') AND r.state = 'waiting' AND r.updated_at < $1::timestamptz
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.status IN ('pending', 'running'))
ORDER BY r.updated_at
LIMIT 20",
    )
    .bind(cutoff)
    .fetch_all(db)
    .await
}

/// LiveRunners.
pub async fn live_runners<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<Vec<Runner>> {
    sqlx::query_as(
        "SELECT id, backend, max_concurrent, running, version, started_at, heartbeat_at, host_workspaces_dir, slot_limit, cache_stats FROM runners WHERE heartbeat_at > now() - interval '45 seconds' ORDER BY started_at",
    )
    .fetch_all(db)
    .await
}

/// LiveWorkRunsCount: runs in flight for the Runs nav count; Personal
/// Assistant chats belong to Chat.
pub async fn live_work_runs_count<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "SELECT count(*)::int FROM runs WHERE state IN ('starting', 'running') AND purpose NOT IN ('chat', 'space_coordinator', 'research', 'workflow', 'learning')",
    )
    .fetch_one(db)
    .await
}

/// LockRunNoWait: plain read used by the runner (it locks inside its own
/// transactions).
pub async fn lock_run_no_wait<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<Option<Run>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUN_COLUMNS} FROM runs WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// LockTurn.
pub async fn lock_turn<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<Option<RunTurn>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TURN_COLUMNS} FROM run_turns WHERE id = $1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// OwnsRunExecution.
pub async fn owns_run_execution<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    token: Option<Uuid>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
  SELECT 1 FROM runs r WHERE r.id = $1 AND r.execution_token = $2 AND r.execution_expires_at > now()
  UNION ALL
  SELECT 1 FROM run_turns t WHERE t.run_id = $1 AND t.execution_token = $2 AND t.execution_expires_at > now()
)::bool",
    )
    .bind(run_id)
    .bind(token)
    .fetch_one(db)
    .await
}

/// A push request with an open PR (sqlc's `PushRequestsWithOpenPRsRow` and
/// `SpacePushRequestsWithOpenPRsRow`, which have the same shape).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct OpenPrPushRequestRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub repo_url: String,
    pub branch: String,
    pub run_id: Option<Uuid>,
    pub pr_url: Option<String>,
    pub pr_number: Option<i32>,
    pub pr_state: Option<String>,
}

/// PushRequestsWithOpenPRs.
pub async fn push_requests_with_open_prs<'e>(
    db: impl PgExecutor<'e>,
    min_age_s: i32,
) -> sqlx::Result<Vec<OpenPrPushRequestRow>> {
    sqlx::query_as(
        "SELECT p.id, p.workspace_id, p.chat_id, p.repo_url, p.branch, p.run_id, p.pr_url, p.pr_number, p.pr_state
FROM push_requests p
JOIN chat_sessions cs ON cs.id = p.chat_id
WHERE p.pr_url IS NOT NULL AND coalesce(p.pr_state, 'open') IN ('draft', 'open')
  AND (p.pr_synced_at IS NULL OR p.pr_synced_at < now() - make_interval(secs => $1::int))
ORDER BY p.pr_synced_at NULLS FIRST
LIMIT 50",
    )
    .bind(min_age_s)
    .fetch_all(db)
    .await
}

/// QueuedRunsCount.
pub async fn queued_runs_count<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<i32> {
    sqlx::query_scalar("SELECT count(*)::int FROM runs WHERE state = 'queued'")
        .fetch_one(db)
        .await
}

/// ReleaseSetupExecution.
pub async fn release_setup_execution<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    execution_token: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET execution_expires_at = now() WHERE id = $1 AND execution_token = $2",
    )
    .bind(id)
    .bind(execution_token)
    .execute(db)
    .await?;
    Ok(())
}

/// ReleaseTurnExecution.
pub async fn release_turn_execution<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    execution_token: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE run_turns SET execution_expires_at = now() WHERE id = $1 AND execution_token = $2",
    )
    .bind(id)
    .bind(execution_token)
    .execute(db)
    .await?;
    Ok(())
}

/// RenewSetupExecution. `None` when the lease is no longer this caller's.
pub async fn renew_setup_execution<'e>(
    db: impl PgExecutor<'e>,
    expires_at: Option<DateTime<Utc>>,
    id: Uuid,
    token: Option<Uuid>,
) -> sqlx::Result<Option<Option<DateTime<Utc>>>> {
    sqlx::query_scalar(
        "UPDATE runs SET execution_expires_at = $1
WHERE id = $2 AND execution_token = $3 AND execution_expires_at > now()
RETURNING execution_expires_at",
    )
    .bind(expires_at)
    .bind(id)
    .bind(token)
    .fetch_optional(db)
    .await
}

/// RenewTurnExecution. `None` when the lease is no longer this caller's.
pub async fn renew_turn_execution<'e>(
    db: impl PgExecutor<'e>,
    expires_at: Option<DateTime<Utc>>,
    id: Uuid,
    token: Option<Uuid>,
) -> sqlx::Result<Option<Option<DateTime<Utc>>>> {
    sqlx::query_scalar(
        "UPDATE run_turns SET execution_expires_at = $1
WHERE id = $2 AND execution_token = $3 AND execution_expires_at > now()
RETURNING execution_expires_at",
    )
    .bind(expires_at)
    .bind(id)
    .bind(token)
    .fetch_optional(db)
    .await
}

/// RequestHoldResume: a person asked to try now; the runner resumes it on
/// its next tick.
pub async fn request_hold_resume<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET hold_until = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// RequeueInterrupted: on every poll: expired worker leases run again (the
/// harness resumes). Unleased records from older runners use their owner's
/// heartbeat instead.
pub async fn requeue_interrupted<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE run_turns SET status = 'pending', process_started_at = NULL, ended_at = NULL, exit_code = NULL,
  execution_token = NULL, execution_expires_at = NULL, leased_node_id = NULL, node_lease_id = NULL
WHERE status = 'running' AND (
  (execution_token IS NOT NULL AND execution_expires_at <= now()) OR
  (execution_token IS NULL AND run_id IN (
  SELECT r.id FROM runs r WHERE r.runner_id = $1 OR r.runner_id IS NULL
    OR r.runner_id NOT IN (SELECT id FROM runners WHERE heartbeat_at > now() - interval '45 seconds'))))
  -- Paused chats are settled with their session lock and interruption below.
  -- Ended runs must also release stale running rows so workspace cleanup works.
  AND run_id IN (SELECT id FROM runs WHERE state <> 'paused')
"#,
    )
    .bind(runner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// RequeueStarting.
pub async fn requeue_starting<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET state = 'queued', execution_token = NULL, execution_expires_at = NULL
WHERE state = 'starting' AND (
  (execution_token IS NOT NULL AND execution_expires_at <= now()) OR
  (execution_token IS NULL AND (runner_id = $1 OR runner_id IS NULL
    OR runner_id NOT IN (SELECT id FROM runners WHERE heartbeat_at > now() - interval '45 seconds'))))",
    )
    .bind(runner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// The result of [`run_active_seconds`] (sqlc's `RunActiveSecondsRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunActiveSecondsRow {
    pub turns: i32,
    pub seconds: f64,
}

/// RunActiveSeconds: time the harness actually ran, across turns (waits
/// don't count).
pub async fn run_active_seconds<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<RunActiveSecondsRow> {
    sqlx::query_as(
        "SELECT count(*)::int AS turns,
  coalesce(sum(extract(epoch FROM (coalesce(ended_at, now()) - process_started_at))), 0)::float8 AS seconds
FROM run_turns WHERE run_id = $1 AND process_started_at IS NOT NULL",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
}

/// A row of [`run_context_tokens`] (sqlc's `RunContextTokensRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RunContextTokensRow {
    pub id: Uuid,
    pub context_tokens: i64,
}

/// RunContextTokens.
pub async fn run_context_tokens<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<RunContextTokensRow>> {
    sqlx::query_as("SELECT id, context_tokens FROM runs WHERE id = ANY($1::uuid[])")
        .bind(ids)
        .fetch_all(db)
        .await
}

/// The result of [`run_tool_output_bytes`] (sqlc's `RunToolOutputBytesRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RunToolOutputBytesRow {
    pub explore_output_bytes: i64,
    pub shell_output_bytes: i64,
    pub other_output_bytes: i64,
}

/// RunToolOutputBytes: what filled a run's context: its turns' tool output
/// bytes, by group.
pub async fn run_tool_output_bytes<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<RunToolOutputBytesRow> {
    sqlx::query_as(
        "SELECT
  coalesce(sum((usage->>'explore_output_bytes')::bigint), 0)::bigint AS explore_output_bytes,
  coalesce(sum((usage->>'shell_output_bytes')::bigint), 0)::bigint AS shell_output_bytes,
  coalesce(sum((usage->>'other_output_bytes')::bigint), 0)::bigint AS other_output_bytes
FROM run_turns WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
}

/// A row of [`run_workspace_host_paths`] (sqlc's `RunWorkspaceHostPathsRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RunWorkspaceHostPathsRow {
    pub id: Uuid,
    pub path: String,
}

/// RunWorkspaceHostPaths: host folders of runs that still have their
/// workspace.
pub async fn run_workspace_host_paths<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<RunWorkspaceHostPathsRow>> {
    sqlx::query_as(
        "SELECT id, workspace_host_path::text AS path FROM runs
WHERE id = ANY($1::uuid[]) AND workspace_host_path IS NOT NULL AND workspace_volume IS NOT NULL",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// A row of [`runner_environments`] (sqlc's `RunnerEnvironmentsRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunnerEnvironmentsRow {
    pub run_id: Uuid,
    pub runner_id: String,
    pub recorded_at: DateTime<Utc>,
    pub payload: serde_json::Value,
}

/// RunnerEnvironments: latest observed setup per runner, or the exact run
/// requested.
pub async fn runner_environments<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    run_id: Option<Uuid>,
) -> sqlx::Result<Vec<RunnerEnvironmentsRow>> {
    sqlx::query_as(
        "SELECT run_id, runner_id, recorded_at, payload FROM (
  SELECT DISTINCT ON (coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, ''))
    r.id AS run_id, coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, '')::text AS runner_id,
    e.at AS recorded_at, e.payload
  FROM run_events e
  JOIN runs r ON r.id = e.run_id
  WHERE r.workspace_id = $1
    AND e.type = 'lifecycle' AND e.payload->>'state' = 'environment_snapshot'
    AND ($2::uuid IS NULL OR r.id = $2)
  ORDER BY coalesce(nullif(e.payload->>'runner_id', ''), r.runner_id, ''), e.at DESC, e.seq DESC
) AS snapshots
ORDER BY recorded_at DESC
LIMIT 50",
    )
    .bind(workspace_id)
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// RunnerSlotLimit: the cap set with SetRunnerSlotLimit; NULL means none.
/// The outer `None` is an unknown runner.
pub async fn runner_slot_limit<'e>(
    db: impl PgExecutor<'e>,
    id: &str,
) -> sqlx::Result<Option<Option<i32>>> {
    sqlx::query_scalar("SELECT slot_limit FROM runners WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// A row of [`secrets_for_run`] (sqlc's `SecretsForRunRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SecretsForRunRow {
    pub id: Uuid,
    pub name: String,
    pub grants_scope: Option<String>,
}

/// SecretsForRun: workspace secrets for a run.
pub async fn secrets_for_run<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<SecretsForRunRow>> {
    sqlx::query_as(
        "SELECT DISTINCT ON (name) id, name, grants_scope FROM secrets
WHERE workspace_id = $1
ORDER BY name",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// SetHostFolderWorkspaces.
pub async fn set_host_folder_workspaces<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    host_folder_workspaces: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workspaces SET host_folder_workspaces = $2, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(host_folder_workspaces)
    .execute(db)
    .await?;
    Ok(())
}

/// SetIdleTurns.
pub async fn set_idle_turns<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    idle_turns: i32,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET idle_turns = $2 WHERE id = $1")
        .bind(id)
        .bind(idle_turns)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunCheckpoint.
pub async fn set_run_checkpoint<'e>(
    db: impl PgExecutor<'e>,
    branch: Option<&str>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runs SET checkpoint_branch = $1, checkpoint_at = now(), checkpoint_error = NULL WHERE id = $2",
    )
    .bind(branch)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// SetRunCheckpointError.
pub async fn set_run_checkpoint_error<'e>(
    db: impl PgExecutor<'e>,
    error: Option<&str>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET checkpoint_error = $1 WHERE id = $2")
        .bind(error)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunContextTokens.
pub async fn set_run_context_tokens<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    context_tokens: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET context_tokens = $2 WHERE id = $1")
        .bind(id)
        .bind(context_tokens)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunCost: harness-reported cost replaces computed or self-reported
/// cost.
pub async fn set_run_cost<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    cost_source: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET cost_source = $2 WHERE id = $1")
        .bind(id)
        .bind(cost_source)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunDispatcher.
pub async fn set_run_dispatcher<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    dispatched_by_user_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET dispatched_by_user_id = $2 WHERE id = $1")
        .bind(id)
        .bind(dispatched_by_user_id)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunReport.
pub async fn set_run_report<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    report: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET report = $2 WHERE id = $1")
        .bind(id)
        .bind(report)
        .execute(db)
        .await?;
    Ok(())
}

/// Persist the continuation with the reset so a requeued turn keeps its brief
/// without consuming another rollover or emitting another lifecycle event.
pub async fn consume_plan_rollover(
    pool: &sqlx::PgPool,
    turn: &RunTurn,
    continuation: &str,
    context_tokens: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE runs SET rollover_requested = false, harness_session_id = NULL, context_tokens = 0
         WHERE id = $1 AND rollover_requested RETURNING id",
    )
    .bind(turn.run_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE run_turns SET input_message = $1
         WHERE id = $2 AND run_id = $3 AND status = 'running'
           AND execution_token IS NOT DISTINCT FROM $4 RETURNING id",
    )
    .bind(continuation)
    .bind(turn.id)
    .bind(turn.run_id)
    .bind(turn.execution_token)
    .fetch_one(&mut *tx)
    .await?;
    super::runs::add_run_event(
        &mut *tx,
        turn.run_id,
        "lifecycle",
        &serde_json::json!({
            "state": "session_rollover",
            "reason": "plan_step",
            "context_tokens": context_tokens,
        }),
    )
    .await?;
    tx.commit().await
}

/// SetRunRolloverRequested.
pub async fn set_run_rollover_requested<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    rollover_requested: bool,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET rollover_requested = $2 WHERE id = $1")
        .bind(id)
        .bind(rollover_requested)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunSession.
pub async fn set_run_session<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    harness_session_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET harness_session_id = $2 WHERE id = $1")
        .bind(id)
        .bind(harness_session_id)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunWorkspace.
pub async fn set_run_workspace<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_volume: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET workspace_volume = $2 WHERE id = $1")
        .bind(id)
        .bind(workspace_volume)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunWorkspaceHostPath.
pub async fn set_run_workspace_host_path<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_host_path: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runs SET workspace_host_path = $2 WHERE id = $1")
        .bind(id)
        .bind(workspace_host_path)
        .execute(db)
        .await?;
    Ok(())
}

/// SetRunnerSlotLimit: caps (or, with NULL, uncaps) every registered
/// runner. Read back on each heartbeat; a runner that registers later starts
/// uncapped.
pub async fn set_runner_slot_limit<'e>(
    db: impl PgExecutor<'e>,
    slot_limit: Option<i32>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE runners SET slot_limit = $1")
        .bind(slot_limit)
        .execute(db)
        .await?;
    Ok(())
}

/// SetWorkspaceDefaultAutoRollover.
pub async fn set_workspace_default_auto_rollover<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    default_auto_rollover_tokens: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workspaces
SET default_auto_rollover_tokens = $2, updated_at = now()
WHERE id = $1",
    )
    .bind(id)
    .bind(default_auto_rollover_tokens)
    .execute(db)
    .await?;
    Ok(())
}

/// SetWorkspaceImageEngine.
pub async fn set_workspace_image_engine<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    image_engine: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE workspaces SET image_engine = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(image_engine)
        .execute(db)
        .await?;
    Ok(())
}

/// Parameters of [`set_workspace_runner_settings`]; `None` keeps a setting.
#[derive(Debug, Clone, PartialEq)]
pub struct SetWorkspaceRunnerSettingsParams {
    pub id: Uuid,
    pub host_folder_workspaces: Option<bool>,
    pub max_concurrent_subagents: Option<i32>,
    pub subagent_tier_routing: Option<bool>,
    pub subagent_tier_models: Option<serde_json::Value>,
}

/// SetWorkspaceRunnerSettings.
pub async fn set_workspace_runner_settings<'e>(
    db: impl PgExecutor<'e>,
    p: &SetWorkspaceRunnerSettingsParams,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workspaces
SET host_folder_workspaces = coalesce($2::boolean, host_folder_workspaces),
    max_concurrent_subagents = coalesce($3::int, max_concurrent_subagents),
    subagent_tier_routing = coalesce($4::boolean, subagent_tier_routing),
    subagent_tier_models = coalesce($5::jsonb, subagent_tier_models),
    updated_at = now()
WHERE id = $1",
    )
    .bind(p.id)
    .bind(p.host_folder_workspaces)
    .bind(p.max_concurrent_subagents)
    .bind(p.subagent_tier_routing)
    .bind(&p.subagent_tier_models)
    .execute(db)
    .await?;
    Ok(())
}

/// SpacePushRequestsWithOpenPRs: open PRs in one space for on-demand
/// refresh (bypasses min_age_s).
pub async fn space_push_requests_with_open_prs<'e>(
    db: impl PgExecutor<'e>,
    space_id: Option<Uuid>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<OpenPrPushRequestRow>> {
    sqlx::query_as(
        "SELECT p.id, p.workspace_id, p.chat_id, p.repo_url, p.branch, p.run_id, p.pr_url, p.pr_number, p.pr_state
FROM push_requests p
JOIN chat_sessions cs ON cs.id = p.chat_id
WHERE cs.space_id = $1 AND cs.workspace_id = $2 AND cs.created_by = $3
  AND NOT cs.hidden AND NOT cs.archived
  AND p.pr_url IS NOT NULL AND coalesce(p.pr_state, 'open') IN ('draft', 'open')
ORDER BY p.pr_synced_at NULLS FIRST
LIMIT 50",
    )
    .bind(space_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// StrandedRuns: managed runs left running with no turn to execute: a
/// runner shut down mid-turn and finished the turn instead of leaving it for
/// RequeueInterrupted. Only this runner's and dead runners' runs, since a
/// live runner may be between a turn and its follow-up.
pub async fn stranded_runs<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT r.id FROM runs r
WHERE r.mode = 'managed' AND r.state = 'running' AND r.purpose NOT IN ('chat', 'space_coordinator')
  AND (r.runner_id = $1 OR r.runner_id IS NULL
    OR r.runner_id NOT IN (SELECT id FROM runners WHERE heartbeat_at > now() - interval '45 seconds'))
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.status IN ('pending', 'running'))
  AND (r.execution_expires_at IS NULL OR r.execution_expires_at <= now())
  AND NOT EXISTS (SELECT 1 FROM run_turns t WHERE t.run_id = r.id AND t.execution_expires_at > now())",
    )
    .bind(runner_id)
    .fetch_all(db)
    .await
}

/// TouchPushRequestPRSync.
pub async fn touch_push_request_pr_sync<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE push_requests SET pr_synced_at = now() WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// UpdatePushRequestPRSync.
pub async fn update_push_request_pr_sync<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    pr_state: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE push_requests SET pr_state = $2, pr_synced_at = now()
WHERE id = $1",
    )
    .bind(id)
    .bind(pr_state)
    .execute(db)
    .await?;
    Ok(())
}

/// WorkspaceDefaultAutoRollover. The outer `None` is an unknown workspace.
pub async fn workspace_default_auto_rollover<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<Option<i64>>> {
    sqlx::query_scalar("SELECT default_auto_rollover_tokens FROM workspaces WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// WorkspaceImageEngine.
pub async fn workspace_image_engine<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT image_engine FROM workspaces WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// The result of [`workspace_runner_settings`] (sqlc's
/// `WorkspaceRunnerSettingsRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct WorkspaceRunnerSettingsRow {
    pub host_folder_workspaces: bool,
    pub max_concurrent_subagents: i32,
    pub subagent_tier_routing: bool,
    pub subagent_tier_models: serde_json::Value,
    pub default_auto_rollover_tokens: Option<i64>,
}

/// WorkspaceRunnerSettings.
pub async fn workspace_runner_settings<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<WorkspaceRunnerSettingsRow>> {
    sqlx::query_as(
        "SELECT host_folder_workspaces, max_concurrent_subagents, subagent_tier_routing, subagent_tier_models, default_auto_rollover_tokens
FROM workspaces
WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

// Runner core (Phase 1c).
//
// Queries of other query files the runner engine reads.

/// GetAgent (`catalog.sql`): one agent of a workspace.
pub async fn get_agent<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<crate::agents::store::Agent>> {
    sqlx::query_as(
        "SELECT id, workspace_id, name, handle, color_index, role, specialty, model, status, max_concurrency, created_at, updated_at, current_definition_version_id, kind, archived_at FROM agents WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// ExpireModelListings (`model_listings.sql`): a runner starting may bring a
/// different harness CLI, whose aliases resolve to different models. Saved
/// models stay readable while they're listed again.
pub async fn expire_model_listings<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<u64> {
    sqlx::query("UPDATE harness_model_listings SET listed_at = NULL WHERE listed_at IS NOT NULL")
        .execute(db)
        .await
        .map(|r| r.rows_affected())
}

/// MarkProviderLimited (`provider_limits.sql`): a workspace's account for a
/// harness is exhausted until `until`.
pub async fn mark_provider_limited<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
    until: DateTime<Utc>,
    reason: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO provider_limits (workspace_id, harness, until, reason)
VALUES ($1, $2, $3, $4)
ON CONFLICT (workspace_id, harness)
DO UPDATE SET until = EXCLUDED.until, reason = EXCLUDED.reason, updated_at = now()",
    )
    .bind(workspace_id)
    .bind(harness)
    .bind(until)
    .bind(reason)
    .execute(db)
    .await
    .map(|_| ())
}

/// ActiveProviderLimitsRow (`provider_limits.sql`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ActiveProviderLimitsRow {
    pub harness: String,
    pub until: DateTime<Utc>,
}

/// ActiveProviderLimits (`provider_limits.sql`): the harnesses a workspace
/// can't use right now.
pub async fn active_provider_limits<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<ActiveProviderLimitsRow>> {
    sqlx::query_as(
        "SELECT harness, until FROM provider_limits
WHERE workspace_id = $1 AND until > now()",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// A `sign_ins` row (`sign_ins.sql`'s `SELECT *`): a sign-in started from
/// Settings, which a runner carries out.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SignInRow {
    pub github_workflow: bool,
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub provider: String,
    pub status: String,
    pub url: String,
    pub user_code: String,
    pub pasted_code: Option<String>,
    pub error: String,
    pub runner_id: Option<String>,
    pub requested_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// ClaimSignIn (`sign_ins.sql`): the oldest pending sign-in, now this
/// runner's.
pub async fn claim_sign_in<'e>(
    db: impl PgExecutor<'e>,
    runner_id: &str,
) -> sqlx::Result<Option<SignInRow>> {
    sqlx::query_as(
        "UPDATE sign_ins SET status = 'running', runner_id = $1, updated_at = now()
WHERE id = (SELECT s.id FROM sign_ins s WHERE s.status = 'pending' AND s.expires_at > now()
            ORDER BY s.created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
RETURNING id, workspace_id, provider, status, url, user_code, pasted_code, error, runner_id, requested_by, created_at, updated_at, expires_at, github_workflow",
    )
    .bind(runner_id)
    .fetch_optional(db)
    .await
}

/// SetSignInPrompt (`sign_ins.sql`): the link (and code) the person needs.
pub async fn set_sign_in_prompt<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    url: &str,
    user_code: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sign_ins SET url = $2, user_code = $3, updated_at = now()
WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(url)
    .bind(user_code)
    .execute(db)
    .await
    .map(|_| ())
}

/// TakeSignInCode (`sign_ins.sql`): hands the pasted code to the runner once
/// and forgets it.
pub async fn take_sign_in_code<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "UPDATE sign_ins s SET pasted_code = NULL, status = 'verifying', updated_at = now()
FROM (SELECT o.id AS old_id, o.pasted_code FROM sign_ins o
      WHERE o.id = $1 AND o.status = 'running' AND o.pasted_code IS NOT NULL FOR UPDATE) old
WHERE s.id = old.old_id
RETURNING old.pasted_code::text AS code",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// SignInStatus (`sign_ins.sql`).
pub async fn sign_in_status<'e>(db: impl PgExecutor<'e>, id: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT status FROM sign_ins WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// FinishSignIn (`sign_ins.sql`): ends a sign-in still in progress.
pub async fn finish_sign_in<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    status: &str,
    error: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sign_ins SET status = $2, error = $3, pasted_code = NULL, updated_at = now()
WHERE id = $1 AND status IN ('pending', 'running', 'verifying')",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .execute(db)
    .await
    .map(|_| ())
}

/// ClearProviderLimit (`provider_limits.sql`).
pub async fn clear_provider_limit<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM provider_limits
WHERE workspace_id = $1 AND harness = $2",
    )
    .bind(workspace_id)
    .bind(harness)
    .execute(db)
    .await
    .map(|_| ())
}

/// LearningCourseForRun (`learning.sql`).
pub async fn learning_course_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Option<LearningCourse>> {
    sqlx::query_as(
        "SELECT c.id, c.workspace_id, c.user_id, c.chat_id, c.research_job_id, c.topic, c.goal, c.level, c.minutes_budget, c.state, c.error, c.round, c.max_sources, c.max_minutes, c.max_cost_micros, c.outline, c.current_lesson, c.created_at, c.ready_at, c.part FROM learning_courses c JOIN learning_runs l ON l.course_id = c.id WHERE l.run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
}

/// PreviousChatWorkspaces (`repositories.sql`): a chat's earlier segments
/// whose workspaces haven't been checkpointed yet.
pub async fn previous_chat_workspaces<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    chat_id: Uuid,
) -> sqlx::Result<Vec<Run>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUN_COLUMNS} FROM runs r WHERE r.id <> $1 AND r.purpose = 'chat'
AND r.state IN ('completed', 'failed', 'cancelled') AND r.workspace_volume IS NOT NULL AND r.checkpoint_at IS NULL
AND r.id IN (SELECT m.run_id FROM chat_messages m WHERE m.session_id = $2)
ORDER BY r.ended_at, r.id
"
    )))
    .bind(run_id)
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// FailStaleChatImageJobs (`chat_image_jobs.sql`): a runner that died
/// mid-step leaves its job running; end it so it stops granting the step's
/// tool allowances.
pub async fn fail_stale_chat_image_jobs<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_image_jobs SET state = 'failed', error = 'interrupted', failure_kind = 'error', finished_at = now()
WHERE run_id = $1 AND state = 'running'
",
    )
    .bind(run_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// DeleteDetachedChatVideoJobs (`chat_videos.sql`): removes up to
/// `row_limit` jobs whose chat is gone, returning the objects only they
/// held: their frames, and their video unless the Library keeps it.
pub async fn delete_detached_chat_video_jobs<'e>(
    db: impl PgExecutor<'e>,
    row_limit: i32,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "WITH j AS (
  SELECT id FROM chat_video_jobs WHERE chat_id IS NULL AND state <> 'running'
  ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED
), f AS (
  DELETE FROM chat_video_frames WHERE job_id IN (SELECT id FROM j) RETURNING blob_key
), d AS (
  DELETE FROM chat_video_jobs WHERE id IN (SELECT id FROM j) RETURNING output_blob_key
)
SELECT f.blob_key::text FROM f
UNION ALL
SELECT d.output_blob_key::text FROM d WHERE d.output_blob_key IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM library_items l WHERE l.blob_key = d.output_blob_key)
",
    )
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// DeleteDetachedChatAudioJobs (`chat_audio.sql`): removes up to
/// `row_limit` jobs whose chat is gone, returning the files only they held
/// (the Library keeps its own).
pub async fn delete_detached_chat_audio_jobs<'e>(
    db: impl PgExecutor<'e>,
    row_limit: i32,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "WITH j AS (
  SELECT id FROM chat_audio_jobs WHERE chat_id IS NULL AND state <> 'running'
  ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED
), d AS (
  DELETE FROM chat_audio_jobs WHERE id IN (SELECT id FROM j) RETURNING output_blob_key
)
SELECT d.output_blob_key::text FROM d WHERE d.output_blob_key IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM library_items l WHERE l.blob_key = d.output_blob_key)
",
    )
    .bind(row_limit)
    .fetch_all(db)
    .await
}

/// DeleteStaleLinkPreviews (`link_previews.sql`): a batch of previews old
/// enough to refetch if anyone opens their reply again. Saved links hold
/// their own copy of the image.
pub async fn delete_stale_link_previews<'e>(
    db: impl PgExecutor<'e>,
    before: DateTime<Utc>,
    row_limit: i32,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "DELETE FROM link_previews WHERE id IN (
  SELECT l.id FROM link_previews l WHERE l.fetched_at < $1 ORDER BY l.fetched_at LIMIT $2
) RETURNING blob_key
",
    )
    .bind(before)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EndedNodeRunCleanup {
    pub run_id: Uuid,
    pub workspace_id: Uuid,
    pub node_id: String,
}

/// Ended Node Link runs whose workspace on one of `connected_node_ids` may be
/// safely removed (`NodeJobKind::WorkspaceCleanup`): no pending/running turns,
/// no push request still staging from the run, no checkpoint failure, either no
/// attached repository or a checkpoint recorded at or after the last executed
/// turn started, and not yet marked `workspace_cleaned` for that `node_id`.
///
/// Includes both `runs.assigned_node_id` and any earlier `run_turns.leased_node_id`
/// so a failover source node's stale checkout is also reclaimed once online.
pub async fn ended_node_runs_for_workspace_cleanup<'e>(
    db: impl PgExecutor<'e>,
    connected_node_ids: &[String],
    failed_before: Option<DateTime<Utc>>,
) -> sqlx::Result<Vec<EndedNodeRunCleanup>> {
    if connected_node_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        r#"SELECT DISTINCT r.id AS run_id, r.workspace_id, n.node_id
FROM runs r
CROSS JOIN LATERAL (
    SELECT r.assigned_node_id AS node_id
    WHERE r.assigned_node_id IS NOT NULL
    UNION
    SELECT t.leased_node_id AS node_id
    FROM run_turns t
    WHERE t.run_id = r.id AND t.leased_node_id IS NOT NULL
) n
WHERE n.node_id = ANY($1::text[])
  AND (
      r.state = 'completed'
      OR (r.purpose IN ('chat', 'space_coordinator') AND r.state IN ('failed', 'cancelled'))
      OR ($2::timestamptz IS NOT NULL
          AND r.state IN ('failed', 'cancelled')
          AND coalesce(r.ended_at, r.updated_at, r.created_at) <= $2::timestamptz)
  )
  AND NOT EXISTS (
      SELECT 1 FROM run_turns t
      WHERE t.run_id = r.id AND t.status IN ('pending', 'running')
  )
  AND NOT EXISTS (
      SELECT 1 FROM push_requests pr
      WHERE pr.state = 'staging'
        AND (
            pr.run_id = r.id
            OR EXISTS (
                SELECT 1 FROM chat_sessions cs
                WHERE cs.id = pr.chat_id AND cs.current_run_id = r.id
            )
        )
  )
  AND r.checkpoint_error IS NULL
  AND (
      NOT (
          r.checkpoint_branch IS NOT NULL
          OR coalesce(r.resolved_spec #>> '{repository,url}', '') <> ''
          OR EXISTS (
              SELECT 1 FROM chat_sessions cs
              JOIN chat_repositories cr ON cr.chat_id = cs.id
              WHERE cs.current_run_id = r.id
                 OR EXISTS (
                     SELECT 1 FROM chat_messages cm
                     WHERE cm.session_id = cs.id AND cm.run_id = r.id
                 )
          )
      )
      OR (
          r.checkpoint_at IS NOT NULL
          AND r.checkpoint_at >= coalesce(
              (SELECT max(coalesce(t.process_started_at, t.started_at)) FROM run_turns t
               WHERE t.run_id = r.id
                 AND (t.exit_code IS NOT NULL OR t.leased_node_id IS NOT NULL)),
              '-infinity'
          )
      )
  )
  AND NOT EXISTS (
      SELECT 1 FROM run_events e
      WHERE e.run_id = r.id
        AND e.type = 'lifecycle'
        AND e.payload->>'state' = 'workspace_cleaned'
        AND e.payload->>'node_id' = n.node_id
  )
LIMIT 64"#,
    )
    .bind(connected_node_ids)
    .bind(failed_before)
    .fetch_all(db)
    .await
}

/// Run IDs in `workspace_id` that must be preserved during an orphan-directory
/// `StoragePrune` pass: every run still known to Postgres unless it is in a
/// terminal state with no active turns, staging push requests, or checkpoint
/// errors, AND every runner node that ever hosted it has recorded
/// `workspace_cleaned`.
pub async fn non_orphan_run_ids_for_workspace<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        r#"SELECT r.id::text
FROM runs r
WHERE r.workspace_id = $1
  AND NOT (
      r.state IN ('completed', 'failed', 'cancelled')
      AND r.checkpoint_error IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM run_turns t
          WHERE t.run_id = r.id AND t.status IN ('pending', 'running')
      )
      AND NOT EXISTS (
          SELECT 1 FROM push_requests pr
          WHERE pr.state = 'staging'
            AND (
                pr.run_id = r.id
                OR EXISTS (
                    SELECT 1 FROM chat_sessions cs
                    WHERE cs.id = pr.chat_id AND cs.current_run_id = r.id
                )
            )
      )
      AND (
          r.assigned_node_id IS NOT NULL
          OR EXISTS (
              SELECT 1 FROM run_turns t
              WHERE t.run_id = r.id AND t.leased_node_id IS NOT NULL
          )
      )
      AND NOT EXISTS (
          SELECT 1
          FROM (
              SELECT r.assigned_node_id AS node_id
              WHERE r.assigned_node_id IS NOT NULL
              UNION
              SELECT t.leased_node_id AS node_id
              FROM run_turns t
              WHERE t.run_id = r.id AND t.leased_node_id IS NOT NULL
          ) hosted
          WHERE NOT EXISTS (
              SELECT 1 FROM run_events e
              WHERE e.run_id = r.id
                AND e.type = 'lifecycle'
                AND e.payload->>'state' = 'workspace_cleaned'
                AND e.payload->>'node_id' = hosted.node_id
          )
      )
  )"#,
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
