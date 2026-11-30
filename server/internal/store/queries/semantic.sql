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
  OR (e.source_kind = 'library' AND NOT EXISTS (
    SELECT 1 FROM library_items l
    WHERE l.id = e.source_id AND l.workspace_id = e.workspace_id
  ))
  OR (e.source_kind = 'recording' AND NOT EXISTS (
    SELECT 1 FROM meeting_recordings r
    WHERE r.id = e.source_id AND r.workspace_id = e.workspace_id
  ))
  OR (e.source_kind = 'mail' AND NOT EXISTS (
    SELECT 1 FROM mail_triage_log l
    JOIN mail_accounts a ON a.id = l.account_id
    WHERE l.id = e.source_id AND a.workspace_id = e.workspace_id
  ))
  OR (e.source_kind = 'calendar' AND NOT EXISTS (
    SELECT 1 FROM calendar_events ce
    WHERE ce.id = e.source_id AND ce.workspace_id = e.workspace_id AND ce.status <> 'cancelled'
  ))
  OR (e.source_kind = 'annotation' AND NOT EXISTS (
    SELECT 1 FROM reader_annotations ra
    WHERE ra.id = e.source_id AND ra.workspace_id = e.workspace_id
  ))
  OR (e.source_kind = 'sheet' AND NOT EXISTS (
    SELECT 1 FROM sheet_workbooks sw
    WHERE sw.id = e.source_id AND sw.workspace_id = e.workspace_id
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

-- name: ListSemanticSourceChatMessages :many
-- Full multi-turn transcript slices (capped to recent 240 messages per chat)
-- for chunked semantic indexing of active non-temporary chats.
SELECT m.session_id, m.seq, m.role, left(m.body_md, 4000)::text AS body_md, m.created_at
FROM (
  SELECT cm.session_id, cm.seq, cm.role, cm.body_md, cm.created_at,
         row_number() OVER (PARTITION BY cm.session_id ORDER BY cm.seq DESC) AS rn
  FROM chat_messages cm
  JOIN chat_sessions c ON c.id = cm.session_id
  WHERE c.workspace_id = $1
    AND NOT c.archived AND NOT c.hidden AND NOT c.temporary
    AND c.parent_chat_id IS NULL
    AND cm.role IN ('user', 'assistant')
    AND cm.body_md <> ''
) m
WHERE m.rn <= 240
ORDER BY m.session_id, m.seq ASC;

-- name: ListSemanticSourceLibraryItems :many
-- Text-bearing Library items (PDFs, documents, files, exports, links, diagrams)
-- eligible for local private semantic indexing.
SELECT id, user_id, kind, title, filename, content_type, size_bytes, blob_key, created_at
FROM library_items
WHERE workspace_id = $1
  AND kind IN ('file', 'document', 'export', 'link', 'diagram')
  AND size_bytes <= 10485760
ORDER BY created_at DESC, id DESC;

-- name: BumpMemoryRecalled :exec
UPDATE memories
SET last_recalled_at = now(),
    recall_count = recall_count + 1
WHERE workspace_id = @workspace_id
  AND user_id = @user_id
  AND superseded_by IS NULL
  AND id = ANY(@ids::uuid[]);

-- name: ListChatContextPreferences :many
-- Returns global (chat_id IS NULL) and optional chat-scoped pin/mute rules for one user.
SELECT * FROM chat_context_preferences
WHERE workspace_id = @workspace_id
  AND user_id = @user_id
  AND (chat_id IS NULL OR (sqlc.narg(chat_id)::uuid IS NOT NULL AND chat_id = sqlc.narg(chat_id)::uuid))
ORDER BY CASE WHEN chat_id IS NULL THEN 0 ELSE 1 END, updated_at DESC, id DESC;

-- name: UpsertChatContextPreference :one
INSERT INTO chat_context_preferences (workspace_id, user_id, chat_id, source_kind, source_id, mode)
VALUES (@workspace_id, @user_id, sqlc.narg(chat_id), @source_kind, @source_id, @mode)
ON CONFLICT (workspace_id, user_id, coalesce(chat_id, '00000000-0000-0000-0000-000000000000'::uuid), source_kind, source_id)
DO UPDATE SET mode = EXCLUDED.mode, updated_at = now()
RETURNING *;

-- name: DeleteChatContextPreference :exec
DELETE FROM chat_context_preferences
WHERE workspace_id = @workspace_id
  AND user_id = @user_id
  AND chat_id IS NOT DISTINCT FROM sqlc.narg(chat_id)::uuid
  AND source_kind = @source_kind
  AND source_id = @source_id;

-- name: ListSemanticSourceRecordings :many
SELECT id, user_id, space_id, title, source_kind, status, duration_ms,
       transcript_text, segments_json, summary_md, action_items_json,
       knowledge_page_path, started_at, updated_at
FROM meeting_recordings
WHERE workspace_id = $1
  AND status IN ('ready', 'transcribing', 'recording')
  AND (transcript_text <> '' OR summary_md <> '' OR title <> '')
ORDER BY updated_at DESC, id DESC
LIMIT 500;

-- name: ListSemanticSourceMail :many
SELECT l.id, a.user_id, l.account_id, l.imap_uid, l.from_email, l.from_name,
       l.subject, l.source_folder, l.action, l.target_folder, l.reason,
       coalesce(q.snippet, '')::text AS snippet,
       l.created_at
FROM mail_triage_log l
JOIN mail_accounts a ON a.id = l.account_id
LEFT JOIN mail_triage_queue q
  ON q.account_id = l.account_id
 AND q.uid_validity = l.uid_validity
 AND q.imap_uid = l.imap_uid
WHERE a.workspace_id = $1
ORDER BY l.created_at DESC, l.id DESC
LIMIT 600;

-- name: ListSemanticSourceCalendarEvents :many
SELECT id, user_id, calendar_name, title, notes, location, url,
       start_at, end_at, all_day, status, attendees_json, updated_at
FROM calendar_events
WHERE workspace_id = $1
  AND status <> 'cancelled'
ORDER BY start_at DESC, id DESC
LIMIT 600;

-- name: ListSemanticSourceAnnotations :many
SELECT id, user_id, source_kind, source_id, source_title, source_url,
       quote, note, color, locator, updated_at
FROM reader_annotations
WHERE workspace_id = $1
ORDER BY updated_at DESC, id DESC
LIMIT 600;

-- name: ListSemanticSourceSheets :many
SELECT id, user_id, space_id, title, description, sheets_json, version, updated_at
FROM sheet_workbooks
WHERE workspace_id = $1
ORDER BY updated_at DESC, id DESC
LIMIT 300;

-- name: ListSemanticSourceSettings :many
SELECT * FROM semantic_source_settings
WHERE workspace_id = @workspace_id
  AND user_id = @user_id
ORDER BY source_kind;

-- name: UpsertSemanticSourceSetting :one
INSERT INTO semantic_source_settings (workspace_id, user_id, source_kind, enabled, local_only, excluded_folders, updated_at)
VALUES (@workspace_id, @user_id, @source_kind, @enabled, @local_only, @excluded_folders, now())
ON CONFLICT (workspace_id, user_id, source_kind)
DO UPDATE SET
  enabled = EXCLUDED.enabled,
  local_only = EXCLUDED.local_only,
  excluded_folders = EXCLUDED.excluded_folders,
  updated_at = now()
RETURNING *;

-- name: GetRecordingForContext :one
SELECT id, workspace_id, user_id, title, source_kind, status, duration_ms,
       transcript_text, summary_md, action_items_json, started_at, updated_at
FROM meeting_recordings
WHERE id = $1 AND workspace_id = $2;

-- name: GetMailLogForContext :one
SELECT l.id, a.workspace_id, a.user_id, l.from_email, l.from_name, l.subject,
       l.source_folder, l.target_folder, l.action, l.reason,
       coalesce(q.snippet, '')::text AS snippet,
       l.created_at
FROM mail_triage_log l
JOIN mail_accounts a ON a.id = l.account_id
LEFT JOIN mail_triage_queue q
  ON q.account_id = l.account_id
 AND q.uid_validity = l.uid_validity
 AND q.imap_uid = l.imap_uid
WHERE l.id = $1 AND a.workspace_id = $2;

-- name: GetCalendarEventForContext :one
SELECT id, workspace_id, user_id, calendar_name, title, notes, location, url,
       start_at, end_at, all_day, status, attendees_json, updated_at
FROM calendar_events
WHERE id = $1 AND workspace_id = $2;

-- name: GetReaderAnnotationForContext :one
SELECT id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
       quote, note, color, locator, updated_at
FROM reader_annotations
WHERE id = $1 AND workspace_id = $2;

-- name: GetSheetWorkbookForContext :one
SELECT id, workspace_id, user_id, title, description, sheets_json, version, updated_at
FROM sheet_workbooks
WHERE id = $1 AND workspace_id = $2;
