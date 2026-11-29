-- +goose Up
-- Auto-RAG context preferences (pin/mute sources globally or per-chat),
-- memory recall tracking for freshness/staleness scoring, and Library item
-- indexing support in semantic_embeddings.

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT IF EXISTS semantic_embeddings_source_kind_check;

ALTER TABLE semantic_embeddings
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN ('page', 'memory', 'chat', 'library'));

ALTER TABLE memories
  ADD COLUMN IF NOT EXISTS last_recalled_at timestamptz,
  ADD COLUMN IF NOT EXISTS recall_count integer NOT NULL DEFAULT 0 CHECK (recall_count >= 0);

CREATE TABLE chat_context_preferences (
  id           uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  chat_id      uuid REFERENCES chat_sessions(id) ON DELETE CASCADE,
  source_kind  text NOT NULL CHECK (source_kind IN ('page', 'memory', 'chat', 'library')),
  source_id    uuid NOT NULL,
  mode         text NOT NULL CHECK (mode IN ('pin', 'mute')),
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX chat_context_preferences_unique_idx
  ON chat_context_preferences (
    workspace_id,
    user_id,
    coalesce(chat_id, '00000000-0000-0000-0000-000000000000'::uuid),
    source_kind,
    source_id
  );

CREATE INDEX chat_context_preferences_lookup_idx
  ON chat_context_preferences (workspace_id, user_id, chat_id);

-- +goose Down
DROP TABLE IF EXISTS chat_context_preferences;

ALTER TABLE memories
  DROP COLUMN IF EXISTS recall_count,
  DROP COLUMN IF EXISTS last_recalled_at;

DELETE FROM semantic_embeddings WHERE source_kind = 'library';

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT IF EXISTS semantic_embeddings_source_kind_check;

ALTER TABLE semantic_embeddings
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN ('page', 'memory', 'chat'));
