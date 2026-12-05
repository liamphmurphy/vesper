-- name: GetChatDevSession :one
SELECT * FROM chat_dev_sessions WHERE chat_id = $1;

-- name: UpsertChatDevSessionAction :one
INSERT INTO chat_dev_sessions (
  chat_id, workspace_id, user_id, run_id, repo_url, repo_dir, branch,
  state, action, action_payload, step, error, updated_at
)
VALUES (
  $1, $2, $3, $4, $5, $6, $7,
  $8, $9, $10, $11, NULL, now()
)
ON CONFLICT (chat_id) DO UPDATE SET
  run_id = COALESCE(EXCLUDED.run_id, chat_dev_sessions.run_id),
  repo_url = CASE WHEN EXCLUDED.repo_url <> '' THEN EXCLUDED.repo_url ELSE chat_dev_sessions.repo_url END,
  repo_dir = CASE WHEN EXCLUDED.repo_dir <> '' THEN EXCLUDED.repo_dir ELSE chat_dev_sessions.repo_dir END,
  branch = CASE WHEN EXCLUDED.branch <> '' THEN EXCLUDED.branch ELSE chat_dev_sessions.branch END,
  state = EXCLUDED.state,
  action = EXCLUDED.action,
  action_payload = EXCLUDED.action_payload,
  step = EXCLUDED.step,
  error = NULL,
  updated_at = now()
RETURNING *;

-- name: ClaimChatDevSessionAction :one
WITH claimed AS (
  SELECT chat_id, action AS claimed_action
  FROM chat_dev_sessions
  WHERE action IS NOT NULL
  ORDER BY updated_at
  LIMIT 1
  FOR UPDATE SKIP LOCKED
)
UPDATE chat_dev_sessions s
SET action = NULL,
    runner_id = sqlc.narg(runner_id),
    stack = COALESCE(sqlc.narg(stack), s.stack),
    updated_at = now()
FROM claimed
WHERE s.chat_id = claimed.chat_id
RETURNING s.*, claimed.claimed_action;

-- name: UpdateChatDevSessionState :one
UPDATE chat_dev_sessions
SET state = $2,
    port = $3,
    base_sha = COALESCE(NULLIF(sqlc.arg(base_sha)::text, ''), base_sha),
    branch = COALESCE(NULLIF(sqlc.arg(branch)::text, ''), branch),
    checkpoint_seq = CASE WHEN sqlc.arg(inc_checkpoint)::boolean THEN checkpoint_seq + 1 ELSE checkpoint_seq END,
    edited_files = COALESCE(sqlc.narg(edited_files)::jsonb, edited_files),
    last_handoff_diff = COALESCE(sqlc.narg(last_handoff_diff)::text, last_handoff_diff),
    last_handoff_at = CASE WHEN sqlc.arg(mark_handoff)::boolean THEN now() ELSE last_handoff_at END,
    step = sqlc.narg(step),
    error = sqlc.narg(error),
    updated_at = now()
WHERE chat_id = $1
RETURNING *;

-- name: UpdateChatDevSessionEdits :exec
UPDATE chat_dev_sessions
SET edited_files = $2,
    branch = COALESCE(NULLIF($3::text, ''), branch),
    updated_at = now()
WHERE chat_id = $1 AND state = 'attached';

-- name: ListAttachedChatDevSessions :many
SELECT * FROM chat_dev_sessions
WHERE state = 'attached' AND (sqlc.narg(stack)::text IS NULL OR stack = sqlc.narg(stack)::text)
ORDER BY updated_at;

-- name: StopStackChatDevSessions :exec
UPDATE chat_dev_sessions
SET state = 'stopped', port = NULL, action = NULL, step = NULL, updated_at = now()
WHERE stack = $1 AND state IN ('attaching', 'attached', 'handing_back');
