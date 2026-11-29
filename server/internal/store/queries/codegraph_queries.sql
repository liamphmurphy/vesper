-- name: CreateCodeGraphQuery :one
INSERT INTO codegraph_queries (run_id, op, params)
VALUES ($1, $2, $3)
RETURNING *;

-- name: GetCodeGraphQuery :one
SELECT * FROM codegraph_queries WHERE id = $1;

-- name: ClaimNextCodeGraphQuery :one
WITH next_q AS (
  SELECT cq.id FROM codegraph_queries cq
  WHERE cq.run_id = sqlc.arg(run_id) AND cq.status = 'queued'
  ORDER BY cq.created_at, cq.id
  FOR UPDATE OF cq SKIP LOCKED
  LIMIT 1
)
UPDATE codegraph_queries q
SET status = 'running'
FROM next_q
WHERE q.id = next_q.id
RETURNING q.*;

-- name: CompleteCodeGraphQuery :exec
UPDATE codegraph_queries
SET status = 'completed',
    result = sqlc.arg(result),
    completed_at = now()
WHERE id = sqlc.arg(id);

-- name: FailCodeGraphQuery :exec
UPDATE codegraph_queries
SET status = 'failed',
    error = sqlc.arg(error),
    completed_at = now()
WHERE id = sqlc.arg(id);

-- name: CancelPendingCodeGraphQueriesForRun :exec
UPDATE codegraph_queries
SET status = 'canceled',
    error = sqlc.arg(error),
    completed_at = now()
WHERE run_id = sqlc.arg(run_id) AND status IN ('queued', 'running');
