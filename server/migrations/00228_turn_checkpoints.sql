-- +goose Up
-- Workstream 2B: Pre-Turn Workspace & Knowledge Checkpoints for one-click /rollback.

CREATE TABLE IF NOT EXISTS turn_checkpoints (
    id                    UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id          UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    chat_id               UUID NOT NULL,
    turn_index            INTEGER NOT NULL DEFAULT 0,
    kind                  TEXT NOT NULL CHECK (kind IN ('git_tree', 'folder_snapshot', 'knowledge_only')),
    workspace_path        TEXT NOT NULL DEFAULT '',
    git_tree_sha          TEXT NOT NULL DEFAULT '',
    snapshot_path         TEXT NOT NULL DEFAULT '',
    snapshot_bytes        BIGINT NOT NULL DEFAULT 0,
    fallback_reason       TEXT NOT NULL DEFAULT '',
    knowledge_page_ids    TEXT[] NOT NULL DEFAULT '{}',
    knowledge_version_ids TEXT[] NOT NULL DEFAULT '{}',
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    rolled_back_at        TIMESTAMPTZ NULL
);

CREATE INDEX IF NOT EXISTS idx_turn_checkpoints_chat
    ON turn_checkpoints (workspace_id, chat_id, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS turn_checkpoints;
