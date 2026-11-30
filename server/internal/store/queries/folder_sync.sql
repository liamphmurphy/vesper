-- Live two-way local folder sync bindings, file watermarks, and conflict resolution.

-- name: ListKnowledgeFolderSyncs :many
SELECT * FROM knowledge_folder_syncs
WHERE workspace_id = $1 AND user_id = $2
ORDER BY created_at DESC, id DESC;

-- name: ListEnabledKnowledgeFolderSyncs :many
SELECT * FROM knowledge_folder_syncs
WHERE enabled = true
ORDER BY coalesce(last_synced_at, '1970-01-01'::timestamptz) ASC, created_at ASC;

-- name: GetKnowledgeFolderSync :one
SELECT * FROM knowledge_folder_syncs
WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: CreateKnowledgeFolderSync :one
INSERT INTO knowledge_folder_syncs (
  workspace_id, user_id, local_path, knowledge_prefix, direction, conflict_policy, enabled
) VALUES ($1, $2, $3, $4, $5, $6, $7)
RETURNING *;

-- name: UpdateKnowledgeFolderSync :one
UPDATE knowledge_folder_syncs
SET knowledge_prefix = $4,
    direction = $5,
    conflict_policy = $6,
    enabled = $7,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING *;

-- name: DeleteKnowledgeFolderSync :execrows
DELETE FROM knowledge_folder_syncs
WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: RecordKnowledgeFolderSyncStatus :one
UPDATE knowledge_folder_syncs
SET files_synced = $2,
    last_synced_at = now(),
    last_error = $3,
    updated_at = now()
WHERE id = $1
RETURNING *;

-- name: ListKnowledgeFolderSyncFiles :many
SELECT * FROM knowledge_folder_sync_files
WHERE sync_id = $1
ORDER BY rel_path ASC;

-- name: UpsertKnowledgeFolderSyncFile :one
INSERT INTO knowledge_folder_sync_files (
  sync_id, rel_path, page_id, last_disk_hash, last_vesper_hash, last_disk_mtime, last_synced_at
) VALUES ($1, $2, $3, $4, $5, $6, now())
ON CONFLICT (sync_id, rel_path) DO UPDATE SET
  page_id = EXCLUDED.page_id,
  last_disk_hash = EXCLUDED.last_disk_hash,
  last_vesper_hash = EXCLUDED.last_vesper_hash,
  last_disk_mtime = EXCLUDED.last_disk_mtime,
  last_synced_at = now()
RETURNING *;

-- name: DeleteKnowledgeFolderSyncFile :exec
DELETE FROM knowledge_folder_sync_files
WHERE sync_id = $1 AND rel_path = $2;

-- name: ListKnowledgeFolderSyncConflicts :many
SELECT * FROM knowledge_folder_sync_conflicts
WHERE sync_id = $1
  AND workspace_id = $2
  AND user_id = $3
  AND ($4::text = '' OR status = $4)
ORDER BY created_at DESC, id DESC
LIMIT 200;

-- name: GetKnowledgeFolderSyncConflict :one
SELECT * FROM knowledge_folder_sync_conflicts
WHERE id = $1 AND workspace_id = $2 AND user_id = $3;

-- name: CreateKnowledgeFolderSyncConflict :one
INSERT INTO knowledge_folder_sync_conflicts (
  sync_id, workspace_id, user_id, rel_path, conflict_path, page_id, disk_hash, vesper_hash, status
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'open')
RETURNING *;

-- name: ResolveKnowledgeFolderSyncConflict :one
UPDATE knowledge_folder_sync_conflicts
SET status = $4,
    resolved_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING *;

-- name: CountOpenFolderSyncConflicts :one
SELECT count(*)::int FROM knowledge_folder_sync_conflicts
WHERE sync_id = $1 AND status = 'open';
