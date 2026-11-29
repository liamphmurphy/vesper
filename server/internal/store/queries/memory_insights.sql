-- Living Memory Engine queries: sleep consolidation insights, freshness touch,
-- and existing knowledge link lookup for cross-note synthesis.

-- name: UpsertMemoryInsight :one
-- Inserts a newly detected insight or refreshes an existing open insight.
-- Already-accepted or dismissed fingerprints are never resurrected.
INSERT INTO memory_insights (
  workspace_id, user_id, persona_id, kind, fingerprint,
  title, summary, detail, source_refs, confidence
) VALUES (
  @workspace_id, @user_id, sqlc.narg(persona_id), @kind, @fingerprint,
  @title, @summary, @detail, @source_refs::jsonb, @confidence
)
ON CONFLICT (workspace_id, user_id, fingerprint) DO UPDATE SET
  title       = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.title ELSE memory_insights.title END,
  summary     = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.summary ELSE memory_insights.summary END,
  detail      = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.detail ELSE memory_insights.detail END,
  source_refs = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.source_refs ELSE memory_insights.source_refs END,
  confidence  = CASE WHEN memory_insights.status = 'open' THEN EXCLUDED.confidence ELSE memory_insights.confidence END,
  updated_at  = CASE WHEN memory_insights.status = 'open' THEN now() ELSE memory_insights.updated_at END
RETURNING *;

-- name: ListMemoryInsights :many
SELECT * FROM memory_insights
WHERE workspace_id = @workspace_id
  AND user_id = @user_id
  AND (sqlc.narg(status)::text IS NULL OR status = sqlc.narg(status)::text)
  AND (sqlc.narg(kind)::text IS NULL OR kind = sqlc.narg(kind)::text)
ORDER BY confidence DESC, updated_at DESC, id DESC
LIMIT @lim;

-- name: GetMemoryInsight :one
SELECT * FROM memory_insights
WHERE id = @id AND workspace_id = @workspace_id AND user_id = @user_id;

-- name: ResolveMemoryInsight :one
UPDATE memory_insights
SET status = @status,
    resolved_at = now(),
    updated_at = now()
WHERE id = @id AND workspace_id = @workspace_id AND user_id = @user_id
RETURNING *;

-- name: TouchMemoryFreshness :one
UPDATE memories
SET updated_at = now(),
    last_recalled_at = now()
WHERE id = @id AND workspace_id = @workspace_id AND user_id = @user_id AND superseded_by IS NULL
RETURNING *;

-- name: ListWorkspaceLiveMemoriesForLiving :many
SELECT id, workspace_id, user_id, persona_id, space_id, title, summary, body, tags, type,
       created_at, updated_at, last_recalled_at, recall_count
FROM memories
WHERE workspace_id = $1 AND superseded_by IS NULL
ORDER BY user_id, updated_at DESC, id DESC;

-- name: ListUserLiveMemoriesForFreshness :many
SELECT id, type, created_at, updated_at, last_recalled_at, recall_count
FROM memories
WHERE workspace_id = $1 AND user_id = $2 AND superseded_by IS NULL
ORDER BY updated_at DESC, id DESC;

-- name: ListWorkspaceKnowledgeLinkPairs :many
SELECT DISTINCT source_id, target_id
FROM knowledge_links
WHERE workspace_id = $1
  AND source_kind = 'artifact'
  AND target_kind = 'artifact'
  AND target_id IS NOT NULL;
