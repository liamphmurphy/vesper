-- +goose Up
-- Workspace-wide default auto-compaction context token threshold for chats
-- without a per-chat override (NULL inherits server ROLLOVER_CONTEXT_TOKENS /
-- 160k fallback; 0 disables auto-compaction by default; > 0 sets token cap).

ALTER TABLE workspaces
  ADD COLUMN default_auto_rollover_tokens BIGINT
    CHECK (default_auto_rollover_tokens IS NULL OR default_auto_rollover_tokens >= 0);

-- +goose Down
ALTER TABLE workspaces
  DROP COLUMN IF EXISTS default_auto_rollover_tokens;
