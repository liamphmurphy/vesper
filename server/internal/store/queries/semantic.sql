-- Local private semantic search vector index (float16 embeddings stored in bytea).

-- name: ListWorkspaceIDsForSemantic :many
SELECT id FROM workspaces ORDER BY created_at, id;

-- name: ListSemanticEmbeddings :many
SELECT * FROM semantic_embeddings
WHERE workspace_id = $1
ORDER BY source_kind, source_id, chunk_index;

-- name: UpsertSemanticEmbedding :exec
INSERT INTO semantic_embeddings (
  workspace_id, source_kind, source_id, chunk_index,
  owner_user_id, audience, persona_id, space_id, project_id, memory_type,
  title, path, snippet, content_hash, model, dim, vector_f16, source_updated, updated_at
) VALUES (
  $1, $2, $3, $4,
  $5, $6, $7, $8, $9, $10,
  $11, $12, $13, $14, $15, $16, $17, $18, now()
)
ON CONFLICT (workspace_id, source_kind, source_id, chunk_index) DO UPDATE SET
  owner_user_id  = EXCLUDED.owner_user_id,
  audience       = EXCLUDED.audience,
  persona_id     = EXCLUDED.persona_id,
  space_id       = EXCLUDED.space_id,
  project_id     = EXCLUDED.project_id,
  memory_type    = EXCLUDED.memory_type,
  title          = EXCLUDED.title,
  path           = EXCLUDED.path,
  snippet        = EXCLUDED.snippet,
  content_hash   = EXCLUDED.content_hash,
  model          = EXCLUDED.model,
  dim            = EXCLUDED.dim,
  vector_f16     = EXCLUDED.vector_f16,
  source_updated = EXCLUDED.source_updated,
  updated_at     = now();

-- name: DeleteSemanticEmbeddingsForSource :exec
DELETE FROM semantic_embeddings
WHERE workspace_id = $1 AND source_kind = $2 AND source_id = $3;

-- name: DeleteSemanticEmbeddingsFromChunk :exec
DELETE FROM semantic_embeddings
WHERE workspace_id = $1 AND source_kind = $2 AND source_id = $3 AND chunk_index >= $4;

-- name: DeleteOrphanSemanticEmbeddings :exec
DELETE FROM semantic_embeddings e
WHERE e.workspace_id = $1 AND (
  (e.source_kind = 'page' AND NOT EXISTS (
    SELECT 1 FROM artifacts a
    WHERE a.id = e.source_id AND a.workspace_id = e.workspace_id AND a.type = 'note' AND a.current_version_id IS NOT NULL
  ))
  OR (e.source_kind = 'memory' AND NOT EXISTS (
    SELECT 1 FROM memories m
    WHERE m.id = e.source_id AND m.workspace_id = e.workspace_id AND m.superseded_by IS NULL
  ))
  OR (e.source_kind = 'chat' AND NOT EXISTS (
    SELECT 1 FROM chat_sessions c
    WHERE c.id = e.source_id AND c.workspace_id = e.workspace_id AND NOT c.archived AND NOT c.hidden AND NOT c.temporary
  ))
);

-- name: ListSemanticSourcePages :many
SELECT a.id, a.title, coalesce(a.path, '')::text AS path, a.audience, a.owner_user_id, a.project_id,
       coalesce(v.body_md, '')::text AS body_md, a.updated_at
FROM artifacts a
JOIN artifact_versions v ON v.id = a.current_version_id
WHERE a.workspace_id = $1 AND a.type = 'note' AND v.body_md IS NOT NULL
ORDER BY a.updated_at DESC, a.id DESC;

-- name: ListSemanticSourceMemories :many
SELECT id, user_id, persona_id, space_id, title, summary, body, tags, type, updated_at
FROM memories
WHERE workspace_id = $1 AND superseded_by IS NULL
ORDER BY updated_at DESC, id DESC;

-- name: ListSemanticSourceChats :many
SELECT c.id, c.created_by, c.space_id, c.project_id, c.title,
       coalesce(c.last_message_at, c.updated_at) AS source_updated,
       coalesce((
         SELECT string_agg(left(m.body_md, 600), E'\n' ORDER BY m.created_at DESC)
         FROM (
           SELECT body_md, created_at FROM chat_messages
           WHERE session_id = c.id AND role IN ('user', 'assistant')
           ORDER BY created_at DESC LIMIT 6
         ) m
       ), '')::text AS recent_text
FROM chat_sessions c
WHERE c.workspace_id = $1 AND NOT c.archived AND NOT c.hidden AND NOT c.temporary AND c.parent_chat_id IS NULL
ORDER BY coalesce(c.last_message_at, c.updated_at) DESC, c.id DESC;

-- name: CountSemanticEmbeddings :many
SELECT source_kind, count(DISTINCT source_id)::int AS docs, count(*)::int AS chunks
FROM semantic_embeddings
WHERE workspace_id = $1
GROUP BY source_kind
ORDER BY source_kind;
