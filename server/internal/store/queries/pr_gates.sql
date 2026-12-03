-- PR Quality Gate proposals (chat approval cards) and ephemeral in-turn
-- workspace verification jobs.

-- name: SupersedePendingPRGateProposals :exec
UPDATE pr_gate_proposals
SET state = 'superseded', decided_at = now()
WHERE chat_id = sqlc.arg(chat_id)
  AND state = 'pending'
  AND target_persona_id IS NOT DISTINCT FROM sqlc.narg(target_persona_id)::uuid
  AND repository IS NOT DISTINCT FROM sqlc.narg(repository)::text;

-- name: CreatePRGateProposal :one
INSERT INTO pr_gate_proposals (
  workspace_id, user_id, chat_id, run_id, proposed_by,
  target_persona_id, proposed_pr_gates, repository, proposed_repo_cfg, proposed_gate_storage, summary
)
VALUES (
  sqlc.arg(workspace_id), sqlc.arg(user_id), sqlc.arg(chat_id), sqlc.narg(run_id), sqlc.narg(proposed_by),
  sqlc.narg(target_persona_id), sqlc.narg(proposed_pr_gates), sqlc.narg(repository), sqlc.narg(proposed_repo_cfg), sqlc.narg(proposed_gate_storage), sqlc.arg(summary)
)
RETURNING *;

-- name: CountPendingPRGateProposals :one
SELECT count(*)::int FROM pr_gate_proposals WHERE chat_id = $1 AND state = 'pending';

-- name: ListPRGateProposals :many
SELECT * FROM pr_gate_proposals WHERE chat_id = $1 ORDER BY created_at, id;

-- name: LockPRGateProposal :one
SELECT * FROM pr_gate_proposals WHERE id = $1 AND chat_id = $2 FOR UPDATE;

-- name: DecidePRGateProposal :one
UPDATE pr_gate_proposals
SET state = sqlc.arg(state), decided_at = now()
WHERE id = sqlc.arg(id)
RETURNING *;

-- name: CreatePRGateJob :one
INSERT INTO pr_gate_jobs (run_id, op, params)
VALUES ($1, $2, $3)
RETURNING *;

-- name: GetPRGateJob :one
SELECT * FROM pr_gate_jobs WHERE id = $1;

-- name: ClaimNextPRGateJob :one
WITH next_j AS (
  SELECT j.id FROM pr_gate_jobs j
  WHERE j.run_id = sqlc.arg(run_id) AND j.status = 'queued'
  ORDER BY j.created_at, j.id
  FOR UPDATE OF j SKIP LOCKED
  LIMIT 1
)
UPDATE pr_gate_jobs j
SET status = 'running'
FROM next_j
WHERE j.id = next_j.id
RETURNING j.*;

-- name: CompletePRGateJob :exec
UPDATE pr_gate_jobs
SET status = 'completed',
    result = sqlc.arg(result),
    completed_at = now()
WHERE id = sqlc.arg(id);

-- name: FailPRGateJob :exec
UPDATE pr_gate_jobs
SET status = 'failed',
    error = sqlc.arg(error),
    completed_at = now()
WHERE id = sqlc.arg(id);

-- name: CancelPendingPRGateJobsForRun :exec
UPDATE pr_gate_jobs
SET status = 'canceled',
    error = sqlc.arg(error),
    completed_at = now()
WHERE run_id = sqlc.arg(run_id) AND status IN ('queued', 'running');
