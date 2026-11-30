-- Event-driven cross-app automation triggers and deduplicated event firing log.

-- name: ListWorkflowTriggers :many
SELECT t.*, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.workspace_id = $1 AND t.user_id = $2
ORDER BY t.created_at DESC, t.id DESC
LIMIT 200;

-- name: ListEnabledTriggersByKind :many
SELECT t.*, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.workspace_id = $1
  AND t.kind = $2
  AND t.enabled = true
  AND w.published IS NOT NULL
ORDER BY t.created_at ASC, t.id ASC;

-- name: ListAllEnabledTriggersByKind :many
SELECT t.*, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.kind = $1
  AND t.enabled = true
  AND w.published IS NOT NULL
ORDER BY t.created_at ASC, t.id ASC;

-- name: GetWorkflowTrigger :one
SELECT t.*, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.id = $1 AND t.workspace_id = $2 AND t.user_id = $3;

-- name: GetWorkflowTriggerByID :one
SELECT t.*, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.id = $1;

-- name: CreateWorkflowTrigger :one
INSERT INTO workflow_triggers (
  workspace_id, user_id, workflow_id, space_id, name, kind, filter_json,
  enabled, cooldown_seconds, max_runs_per_hour, webhook_secret_hash
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING *;

-- name: UpdateWorkflowTrigger :one
UPDATE workflow_triggers
SET name = $4,
    space_id = $5,
    filter_json = $6,
    enabled = $7,
    cooldown_seconds = $8,
    max_runs_per_hour = $9,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING *;

-- name: RotateWorkflowTriggerWebhookSecret :one
UPDATE workflow_triggers
SET webhook_secret_hash = $4,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING *;

-- name: DeleteWorkflowTrigger :execrows
DELETE FROM workflow_triggers
WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: RecordWorkflowTriggerFired :exec
UPDATE workflow_triggers
SET last_fired_at = now(),
    run_count = run_count + 1,
    last_error = '',
    updated_at = now()
WHERE id = $1;

-- name: RecordWorkflowTriggerError :exec
UPDATE workflow_triggers
SET last_error = $2,
    updated_at = now()
WHERE id = $1;

-- name: CountTriggerFiresSince :one
SELECT count(*)::int FROM automation_events
WHERE trigger_id = $1
  AND status = 'fired'
  AND created_at >= $2;

-- name: HasFiredDedupEvent :one
SELECT EXISTS (
  SELECT 1 FROM automation_events
  WHERE trigger_id = $1
    AND dedup_key = $2
    AND status = 'fired'
)::boolean;

-- name: CreateAutomationEvent :one
INSERT INTO automation_events (
  workspace_id, user_id, trigger_id, workflow_run_id, event_kind,
  dedup_key, causation_depth, origin_run_id, status, detail, payload_json
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING *;

-- name: ListAutomationEvents :many
SELECT e.*, t.name AS trigger_name, w.name AS workflow_name
FROM automation_events e
JOIN workflow_triggers t ON t.id = e.trigger_id
JOIN workflows w ON w.id = t.workflow_id
WHERE e.workspace_id = $1
  AND e.user_id = $2
  AND (sqlc.narg(trigger_id)::uuid IS NULL OR e.trigger_id = sqlc.narg(trigger_id)::uuid)
ORDER BY e.created_at DESC, e.id DESC
LIMIT $3;

-- name: ListUpcomingCalendarEventsForTriggers :many
SELECT * FROM calendar_events
WHERE workspace_id = $1
  AND user_id = $2
  AND status <> 'cancelled'
  AND start_at >= $3
  AND start_at <= $4
ORDER BY start_at ASC;

-- name: ListRecentlyEndedCalendarEventsForTriggers :many
SELECT * FROM calendar_events
WHERE workspace_id = $1
  AND user_id = $2
  AND status <> 'cancelled'
  AND end_at >= $3
  AND end_at <= $4
ORDER BY end_at ASC;
