-- Co-Pilot Browser Mode queries. Every query scopes to user_id.

-- name: CreateBrowserCoPilotShare :one
INSERT INTO browser_shares (
  workspace_id, user_id, chat_id, tab_id, start_url, until, include_screenshot,
  url, title, page_text, snapshot_at,
  copilot_enabled, copilot_paused, copilot_pause_reason, origin_host
)
VALUES ($1, $2, $3, $4, $5, 'stop', true, $5, $6, '', now(), true, $7, $8, $9)
RETURNING *;

-- name: SetBrowserShareCoPilot :one
UPDATE browser_shares
SET
  copilot_enabled = $3,
  copilot_paused = $4,
  copilot_pause_reason = $5,
  until = CASE WHEN $3 THEN 'stop' ELSE until END,
  origin_host = CASE WHEN sqlc.arg(origin_host)::text <> '' THEN sqlc.arg(origin_host)::text ELSE origin_host END,
  url = CASE WHEN sqlc.arg(url)::text <> '' THEN sqlc.arg(url)::text ELSE url END,
  title = CASE WHEN sqlc.arg(title)::text <> '' THEN sqlc.arg(title)::text ELSE title END,
  snapshot_at = now()
WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
RETURNING *;

-- name: SetBrowserShareCoPilotPause :one
UPDATE browser_shares
SET
  copilot_paused = $3,
  copilot_pause_reason = $4
WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
RETURNING *;

-- name: UpdateBrowserShareCoPilotSnapshot :one
UPDATE browser_shares
SET
  url = CASE WHEN sqlc.arg(url)::text <> '' THEN sqlc.arg(url)::text ELSE url END,
  title = CASE WHEN sqlc.arg(title)::text <> '' THEN sqlc.arg(title)::text ELSE title END,
  page_text = $3,
  som_elements = $4,
  snapshot_at = now()
WHERE id = $1 AND user_id = $2 AND stopped_at IS NULL
RETURNING *;

-- name: ActiveBrowserShareForTab :one
SELECT * FROM browser_shares
WHERE user_id = $1 AND tab_id = $2 AND stopped_at IS NULL;

-- name: ListActiveCoPilotShares :many
SELECT s.*, coalesce(c.title, '')::text AS chat_title
FROM browser_shares s
LEFT JOIN chat_sessions c ON c.id = s.chat_id
WHERE s.user_id = $1
  AND s.stopped_at IS NULL
  AND s.copilot_enabled = true
  AND (sqlc.arg(tab_id)::text = '' OR s.tab_id = sqlc.arg(tab_id)::text)
ORDER BY s.started_at DESC;

-- name: CreateBrowserCoPilotCommand :one
INSERT INTO browser_copilot_commands (
  share_id, workspace_id, user_id, chat_id, persona_id,
  kind, payload, status, gate_reason, gate_summary
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
RETURNING *;

-- name: GetBrowserCoPilotCommand :one
SELECT c.*, s.tab_id
FROM browser_copilot_commands c
JOIN browser_shares s ON s.id = c.share_id
WHERE c.id = $1 AND c.user_id = $2;

-- name: ListPendingBrowserCoPilotCommands :many
SELECT c.*, s.tab_id
FROM browser_copilot_commands c
JOIN browser_shares s ON s.id = c.share_id
WHERE c.user_id = $1
  AND c.status IN ('pending', 'approved', 'awaiting_approval')
  AND s.stopped_at IS NULL
  AND (sqlc.arg(tab_id)::text = '' OR s.tab_id = sqlc.arg(tab_id)::text)
ORDER BY c.created_at ASC;

-- name: CompleteBrowserCoPilotCommand :one
UPDATE browser_copilot_commands
SET
  status = $3,
  result = $4,
  error = $5,
  updated_at = now(),
  completed_at = now()
WHERE id = $1 AND user_id = $2 AND status IN ('pending', 'approved', 'running')
RETURNING *;

-- name: DecideBrowserCoPilotCommand :one
UPDATE browser_copilot_commands
SET
  status = $3,
  error = $4,
  updated_at = now(),
  completed_at = CASE WHEN $3 IN ('denied', 'canceled') THEN now() ELSE completed_at END
WHERE id = $1 AND user_id = $2 AND status = 'awaiting_approval'
RETURNING *;

-- name: CancelPendingCoPilotCommandsForShare :exec
UPDATE browser_copilot_commands
SET
  status = 'canceled',
  error = $2,
  updated_at = now(),
  completed_at = now()
WHERE share_id = $1 AND status IN ('pending', 'approved', 'awaiting_approval', 'running');

-- name: CancelPendingCoPilotCommandsForShareExcept :exec
UPDATE browser_copilot_commands
SET
  status = 'canceled',
  error = $2,
  updated_at = now(),
  completed_at = now()
WHERE share_id = $1 AND id <> $3 AND status IN ('pending', 'approved', 'awaiting_approval', 'running');

-- name: CancelPendingCoPilotCommandsForTab :exec
UPDATE browser_copilot_commands c
SET
  status = 'canceled',
  error = $3,
  updated_at = now(),
  completed_at = now()
FROM browser_shares s
WHERE c.share_id = s.id
  AND s.user_id = $1
  AND s.tab_id = $2
  AND s.stopped_at IS NULL
  AND c.status IN ('pending', 'approved', 'awaiting_approval', 'running');

-- name: CancelPendingCoPilotCommandsForChat :exec
UPDATE browser_copilot_commands c
SET
  status = 'canceled',
  error = $2,
  updated_at = now(),
  completed_at = now()
FROM browser_shares s
WHERE c.share_id = s.id
  AND s.chat_id = $1
  AND s.stopped_at IS NULL
  AND c.status IN ('pending', 'approved', 'awaiting_approval', 'running');

-- name: CancelBrowserCoPilotCommand :execrows
UPDATE browser_copilot_commands
SET
  status = 'canceled',
  error = $3,
  updated_at = now(),
  completed_at = now()
WHERE id = $1 AND user_id = $2 AND status IN ('pending', 'awaiting_approval');

-- name: LatestCoPilotMaxElementsForShare :one
SELECT coalesce((payload->>'max_elements')::int, 0)::int AS max_elements
FROM browser_copilot_commands
WHERE share_id = $1
  AND user_id = $2
  AND payload ? 'max_elements'
  AND (payload->>'max_elements') ~ '^[0-9]+$'
ORDER BY created_at DESC
LIMIT 1;
