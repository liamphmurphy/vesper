-- +goose Up
-- Universal Context Fabric (recordings, mail, calendar, reader annotations, sheets)
-- with per-source recall privacy settings, plus Live Two-Way Local Folder Sync for Knowledge.

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT IF EXISTS semantic_embeddings_source_kind_check;

ALTER TABLE semantic_embeddings
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  ));

ALTER TABLE chat_context_preferences
  DROP CONSTRAINT IF EXISTS chat_context_preferences_source_kind_check;

ALTER TABLE chat_context_preferences
  ADD CONSTRAINT chat_context_preferences_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  ));

CREATE TABLE semantic_source_settings (
  workspace_id     uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source_kind      text NOT NULL CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  )),
  enabled          boolean NOT NULL DEFAULT true,
  local_only       boolean NOT NULL DEFAULT false,
  excluded_folders text[] NOT NULL DEFAULT '{}',
  updated_at       timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, user_id, source_kind)
);

-- Local filesystem bindings for two-way Markdown/Obsidian folder sync.
-- Machine-local paths and watermarks are excluded from instance export.
CREATE TABLE knowledge_folder_syncs (
  id               uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id     uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  local_path       text NOT NULL CHECK (length(btrim(local_path)) BETWEEN 1 AND 1024),
  knowledge_prefix text NOT NULL DEFAULT '' CHECK (length(knowledge_prefix) <= 300),
  direction        text NOT NULL DEFAULT 'bidirectional' CHECK (direction IN ('bidirectional', 'pull_only', 'push_only')),
  conflict_policy  text NOT NULL DEFAULT 'keep_both' CHECK (conflict_policy IN ('keep_both', 'local_wins', 'vesper_wins')),
  enabled          boolean NOT NULL DEFAULT true,
  files_synced     integer NOT NULL DEFAULT 0 CHECK (files_synced >= 0),
  last_synced_at   timestamptz,
  last_error       text NOT NULL DEFAULT '',
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, user_id, local_path)
);

CREATE INDEX knowledge_folder_syncs_owner_idx
  ON knowledge_folder_syncs (workspace_id, user_id, created_at DESC);

CREATE TABLE knowledge_folder_sync_files (
  sync_id          uuid NOT NULL REFERENCES knowledge_folder_syncs(id) ON DELETE CASCADE,
  rel_path         text NOT NULL CHECK (length(rel_path) BETWEEN 1 AND 600),
  page_id          uuid REFERENCES artifacts(id) ON DELETE SET NULL,
  last_disk_hash   text NOT NULL DEFAULT '',
  last_vesper_hash text NOT NULL DEFAULT '',
  last_disk_mtime  timestamptz,
  last_synced_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (sync_id, rel_path)
);

CREATE TABLE knowledge_folder_sync_conflicts (
  id            uuid PRIMARY KEY DEFAULT uuid_v7(),
  sync_id       uuid NOT NULL REFERENCES knowledge_folder_syncs(id) ON DELETE CASCADE,
  workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  rel_path      text NOT NULL,
  conflict_path text NOT NULL DEFAULT '',
  page_id       uuid REFERENCES artifacts(id) ON DELETE SET NULL,
  disk_hash     text NOT NULL DEFAULT '',
  vesper_hash   text NOT NULL DEFAULT '',
  status        text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'resolved_local', 'resolved_vesper', 'dismissed')),
  created_at    timestamptz NOT NULL DEFAULT now(),
  resolved_at   timestamptz
);

CREATE INDEX knowledge_folder_sync_conflicts_open_idx
  ON knowledge_folder_sync_conflicts (sync_id, status, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS knowledge_folder_sync_conflicts;
DROP TABLE IF EXISTS knowledge_folder_sync_files;
DROP TABLE IF EXISTS knowledge_folder_syncs;
DROP TABLE IF EXISTS semantic_source_settings;

DELETE FROM chat_context_preferences
  WHERE source_kind NOT IN ('page', 'memory', 'chat', 'library');

ALTER TABLE chat_context_preferences
  DROP CONSTRAINT IF EXISTS chat_context_preferences_source_kind_check;

ALTER TABLE chat_context_preferences
  ADD CONSTRAINT chat_context_preferences_source_kind_check
  CHECK (source_kind IN ('page', 'memory', 'chat', 'library'));

DELETE FROM semantic_embeddings
  WHERE source_kind NOT IN ('page', 'memory', 'chat', 'library');

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT IF EXISTS semantic_embeddings_source_kind_check;

ALTER TABLE semantic_embeddings
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN ('page', 'memory', 'chat', 'library'));
