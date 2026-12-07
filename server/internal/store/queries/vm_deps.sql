-- Dynamic microVM dependency and capability requests, chat grants, workspace
-- nixpkgs pinning/toolbox, and runner cache maintenance jobs.

-- name: GetWorkspaceVMDepsConfig :one
SELECT vm_deps_config FROM workspaces WHERE id = $1;

-- name: ListWorkspacesVMDepsConfig :many
SELECT id, vm_deps_config FROM workspaces ORDER BY created_at ASC;

-- name: SetWorkspaceVMDepsConfig :one
UPDATE workspaces
SET vm_deps_config = sqlc.arg(vm_deps_config)::jsonb, updated_at = now()
WHERE id = sqlc.arg(id)
RETURNING vm_deps_config;

-- name: CreateVMDependencyRequest :one
INSERT INTO vm_dependency_requests (
  workspace_id, user_id, chat_id, run_id, persona_id, space_id,
  kind, packages, remove_packages, replace_packages, capability, flake_ref, repo_key, reason,
  state, decision_scope, progress, decided_at
)
VALUES (
  $1, $2, $3, $4, $5, $6,
  $7, COALESCE(sqlc.arg(packages)::text[], '{}'), COALESCE(sqlc.arg(remove_packages)::text[], '{}'), $8, $9, $10, $11, $12,
  $13, $14, COALESCE(sqlc.arg(progress)::jsonb, '{}'::jsonb),
  CASE WHEN $13 <> 'pending' THEN now() ELSE NULL END
)
RETURNING *;

-- name: GetVMDependencyRequest :one
SELECT * FROM vm_dependency_requests WHERE id = $1;

-- name: GetVMDependencyRequestForUser :one
SELECT * FROM vm_dependency_requests
WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: ListChatVMDependencyRequests :many
SELECT * FROM vm_dependency_requests
WHERE chat_id = $1
ORDER BY created_at DESC, id DESC
LIMIT 30;

-- name: CountPendingChatVMDependencyRequests :one
SELECT count(*)::int FROM vm_dependency_requests
WHERE chat_id = $1 AND state = 'pending';

-- name: DecideVMDependencyRequest :one
UPDATE vm_dependency_requests
SET state = $2, decision_scope = $3, decided_at = now(),
    completed_at = CASE WHEN $2 IN ('denied', 'expired', 'installed') THEN now() ELSE completed_at END
WHERE id = $1 AND workspace_id = $4 AND user_id = $5 AND state = 'pending'
RETURNING *;

-- name: CompleteVMDependencyRequest :one
UPDATE vm_dependency_requests
SET state = $2, decision_scope = $3, progress = sqlc.arg(progress)::jsonb,
    decided_at = now(), completed_at = now()
WHERE id = $1 AND workspace_id = $4 AND user_id = $5 AND state = 'pending'
RETURNING *;

-- name: ExpireVMDependencyRequest :exec
UPDATE vm_dependency_requests
SET state = 'expired', decided_at = now(), completed_at = now()
WHERE id = $1 AND state = 'pending';

-- name: ClaimApprovedVMDependencyRequest :one
UPDATE vm_dependency_requests
SET state = 'installing'
WHERE id = (
  SELECT id FROM vm_dependency_requests
  WHERE state = 'approved'
  ORDER BY created_at, id
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
RETURNING *;

-- name: UpdateVMDependencyRequestProgress :exec
UPDATE vm_dependency_requests
SET progress = sqlc.arg(progress)::jsonb
WHERE id = sqlc.arg(id);

-- name: FinishVMDependencyRequest :one
UPDATE vm_dependency_requests
SET state = $2, progress = sqlc.arg(progress)::jsonb, completed_at = now()
WHERE id = $1
RETURNING *;

-- name: UpsertChatVMGrant :exec
INSERT INTO chat_vm_grants (chat_id, kind, value, scope)
VALUES ($1, $2, $3, $4)
ON CONFLICT (chat_id, kind, value) DO UPDATE
SET scope = EXCLUDED.scope, granted_at = now();

-- name: ListChatVMGrants :many
SELECT * FROM chat_vm_grants
WHERE chat_id = $1
ORDER BY kind, value;

-- name: HasChatVMGrant :one
SELECT EXISTS (
  SELECT 1 FROM chat_vm_grants
  WHERE chat_id = $1 AND kind = $2 AND value = $3
)::bool;

-- name: SetPersonaVMDeps :one
UPDATE personas
SET vm_deps = sqlc.arg(vm_deps)::jsonb, revision = revision + 1, updated_at = now()
WHERE id = sqlc.arg(id) AND workspace_id = sqlc.arg(workspace_id) AND user_id = sqlc.arg(user_id)
RETURNING *;

-- name: CreateRunnerCacheJob :one
INSERT INTO runner_cache_jobs (workspace_id, op, target, flake_ref)
VALUES ($1, $2, $3, $4)
RETURNING *;

-- name: ClaimRunnerCacheJob :one
UPDATE runner_cache_jobs
SET status = 'running'
WHERE id = (
  SELECT id FROM runner_cache_jobs
  WHERE status = 'queued'
  ORDER BY created_at, id
  FOR UPDATE SKIP LOCKED
  LIMIT 1
)
RETURNING *;

-- name: FinishRunnerCacheJob :exec
UPDATE runner_cache_jobs
SET status = $2, result = sqlc.arg(result)::jsonb, error = $3, completed_at = now()
WHERE id = $1;

-- name: ListRecentRunnerCacheJobs :many
SELECT * FROM runner_cache_jobs
WHERE workspace_id = $1
ORDER BY created_at DESC, id DESC
LIMIT 12;
