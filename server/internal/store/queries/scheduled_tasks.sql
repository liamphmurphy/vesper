-- Scheduled tasks are private to one person.

-- name: CreateScheduledTask :one
INSERT INTO scheduled_tasks (
  workspace_id, user_id, name, kind, instructions, workflow_id, persona_id, project_id, space_id, chat_id,
  connector_ids, custom_app_id, custom_app_tool, custom_app_args,
  frequency, weekdays, month_day, at_time, timezone, cron, enabled,
  fresh_chat_per_run, fresh_context_per_run, max_minutes, max_cost_micros, next_run_at
)
VALUES (
  $1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
  $11, $12, $13, $14,
  $15, $16, $17, $18, $19, $20, $21,
  $22, $23, $24, $25, $26
) RETURNING *;

-- name: UpdateScheduledTask :one
-- Returns no row when the revision is stale.
UPDATE scheduled_tasks
SET name = $4, kind = $5, instructions = $6, workflow_id = $7, persona_id = $8, project_id = $9, space_id = $10, chat_id = $11,
    connector_ids = $12, custom_app_id = $13, custom_app_tool = $14, custom_app_args = $15,
    frequency = $16, weekdays = $17, month_day = $18, at_time = $19, timezone = $20, cron = $21, enabled = $22,
    fresh_chat_per_run = $23, fresh_context_per_run = $24, max_minutes = $25, max_cost_micros = $26, next_run_at = $27,
    revision = revision + 1, updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND revision = $3 RETURNING *;

-- name: SetScheduledTaskChat :one
UPDATE scheduled_tasks SET chat_id = $2, updated_at = now() WHERE id = $1 RETURNING *;

-- name: GetScheduledTaskByChat :one
SELECT * FROM scheduled_tasks WHERE chat_id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: ListScheduledTasks :many
SELECT * FROM scheduled_tasks WHERE workspace_id = $1 AND user_id = $2 ORDER BY created_at, id;

-- name: GetScheduledTask :one
SELECT * FROM scheduled_tasks WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: DeleteScheduledTask :execrows
DELETE FROM scheduled_tasks WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: NextDueScheduledTask :one
-- However many times a task came due while Vesper was off, it is claimed once:
-- the caller moves next_run_at past now in the same transaction.
SELECT * FROM scheduled_tasks WHERE enabled AND next_run_at <= now() ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED;

-- name: AdvanceScheduledTask :exec
UPDATE scheduled_tasks SET next_run_at = $2 WHERE id = $1;

-- name: HasActiveScheduledRun :one
-- True when this task already has a run in flight OR its persistent chat is
-- actively answering the person (never collide with a live conversation).
SELECT (
  EXISTS (SELECT 1 FROM scheduled_task_runs WHERE task_id = $1 AND state IN ('running', 'waiting'))
  OR EXISTS (
    SELECT 1 FROM scheduled_tasks t
    JOIN chat_sessions c ON c.id = t.chat_id
    WHERE t.id = $1 AND NOT t.fresh_chat_per_run AND c.state = 'running'
  )
)::bool;

-- name: CreateScheduledRun :one
INSERT INTO scheduled_task_runs (task_id, trigger) VALUES ($1, $2) RETURNING *;

-- name: AttachScheduledRun :exec
UPDATE scheduled_task_runs
SET chat_id = $2, workflow_run_id = $3, trigger_message_id = $4, fresh_context = $5
WHERE id = $1;

-- name: ActiveScheduledRuns :many
SELECT r.*, t.workspace_id, t.user_id, t.kind, t.max_minutes, t.max_cost_micros
FROM scheduled_task_runs r JOIN scheduled_tasks t ON t.id = r.task_id
WHERE r.state IN ('running', 'waiting') ORDER BY r.started_at LIMIT 200;

-- name: SetScheduledRunState :exec
UPDATE scheduled_task_runs SET state = $2 WHERE id = $1 AND state IN ('running', 'waiting');

-- name: FinishScheduledRun :exec
UPDATE scheduled_task_runs SET state = $2, summary = $3, error = $4, cost_micros = $5, finished_at = now() WHERE id = $1 AND state IN ('running', 'waiting');

-- name: RecentScheduledRuns :many
-- Each of the person's tasks' latest runs, newest first (up to 25 per task for 30d inspector stats).
SELECT * FROM (
  SELECT r.*, row_number() OVER (PARTITION BY r.task_id ORDER BY r.started_at DESC, r.id DESC) AS n
  FROM scheduled_task_runs r JOIN scheduled_tasks t ON t.id = r.task_id
  WHERE t.workspace_id = $1 AND t.user_id = $2
) ranked WHERE n <= 25 ORDER BY started_at DESC, id DESC;

-- name: ScheduledTasksForChats :many
-- Batch lookup of scheduled task metadata for a set of chats: either the task that
-- owns the chat as its persistent thread, or the task whose run spawned a per-run chat.
SELECT
  c.id AS chat_id,
  coalesce(t.chat_id = c.id, false)::bool AS is_persistent_thread,
  t.id, t.name, t.enabled, t.frequency, t.weekdays, t.month_day, t.at_time, t.timezone, t.cron,
  t.next_run_at, t.fresh_chat_per_run, t.fresh_context_per_run, t.revision,
  coalesce(lr.state, '')::text AS last_run_state,
  coalesce(lr.started_at, to_timestamp(0))::timestamptz AS last_run_at,
  coalesce(lr.error, '')::text AS last_run_error
FROM chat_sessions c
JOIN LATERAL (
  SELECT st.*
  FROM scheduled_tasks st
  WHERE st.workspace_id = sqlc.arg(workspace_id)
    AND st.user_id = sqlc.arg(user_id)
    AND (
      st.chat_id = c.id
      OR EXISTS (SELECT 1 FROM scheduled_task_runs sr WHERE sr.task_id = st.id AND sr.chat_id = c.id)
    )
  ORDER BY coalesce(st.chat_id = c.id, false) DESC, st.updated_at DESC
  LIMIT 1
) t ON true
LEFT JOIN LATERAL (
  SELECT r.id, r.state, r.started_at, r.error
  FROM scheduled_task_runs r
  WHERE r.task_id = t.id
  ORDER BY r.started_at DESC, r.id DESC
  LIMIT 1
) lr ON true
WHERE c.id = ANY(sqlc.arg(chat_ids)::uuid[]);

-- name: ScheduledRunsForMessages :many
SELECT id, task_id, trigger_message_id, trigger, state, fresh_context, started_at, finished_at, cost_micros, error
FROM scheduled_task_runs
WHERE trigger_message_id = ANY(sqlc.arg(message_ids)::uuid[]);

-- name: LastAssistantBody :one
SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1;

-- name: LastAssistantReplyAfterMessage :one
-- Assistant reply produced for a specific trigger message in a persistent recurring chat:
-- searches messages strictly after the trigger and before any subsequent user message.
WITH trig AS (
  SELECT cm.seq AS trig_seq
  FROM chat_messages cm
  WHERE cm.id = sqlc.arg(trigger_message_id)::uuid
    AND cm.session_id = sqlc.arg(session_id)::uuid
), next_user AS (
  SELECT min(u.seq) AS next_seq
  FROM chat_messages u
  JOIN trig ON u.seq > trig.trig_seq
  WHERE u.session_id = sqlc.arg(session_id)::uuid
    AND u.role = 'user'
)
SELECT m.body_md, m.usage
FROM chat_messages m
JOIN trig ON m.seq > trig.trig_seq
LEFT JOIN next_user ON true
WHERE m.session_id = sqlc.arg(session_id)::uuid
  AND m.role = 'assistant'
  AND (next_user.next_seq IS NULL OR m.seq < next_user.next_seq)
ORDER BY m.seq DESC
LIMIT 1;

-- name: GetWorkflowRunByID :one
SELECT * FROM workflow_runs WHERE id = $1;
