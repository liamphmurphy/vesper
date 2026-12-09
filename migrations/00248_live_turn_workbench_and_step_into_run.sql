-- +goose Up
-- Live Turn Workbench (line-anchored mid-turn steers) & Step Into Run
-- (interactive microVM /dev co-editing sessions per chat).

ALTER TABLE chat_steers
  ADD COLUMN file_path TEXT,
  ADD COLUMN line_number INTEGER,
  ADD COLUMN end_line_number INTEGER,
  ADD COLUMN hunk_context TEXT;

ALTER TABLE chat_steers
  ADD CONSTRAINT chat_steers_line_number_positive
    CHECK (line_number IS NULL OR line_number > 0),
  ADD CONSTRAINT chat_steers_end_line_valid
    CHECK (end_line_number IS NULL OR (line_number IS NOT NULL AND end_line_number >= line_number));

CREATE TRIGGER chat_steers_notify_insert AFTER INSERT ON chat_steers
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'session_id');
CREATE TRIGGER chat_steers_notify_update AFTER UPDATE ON chat_steers
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'session_id');
CREATE TRIGGER chat_steers_notify_delete AFTER DELETE ON chat_steers
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'session_id');

CREATE TABLE chat_dev_sessions (
  chat_id          UUID PRIMARY KEY REFERENCES chat_sessions(id) ON DELETE CASCADE,
  workspace_id     UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id          UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  run_id           UUID REFERENCES runs(id) ON DELETE SET NULL,
  runner_id        TEXT REFERENCES runners(id) ON DELETE SET NULL,
  stack            TEXT,
  repo_url         TEXT NOT NULL DEFAULT '',
  repo_dir         TEXT NOT NULL DEFAULT '',
  branch           TEXT NOT NULL DEFAULT '',
  state            TEXT NOT NULL DEFAULT 'stopped'
                     CHECK (state IN ('stopped', 'attaching', 'attached', 'handing_back', 'error')),
  action           TEXT
                     CHECK (action IS NULL OR action IN ('attach', 'detach', 'hand_back', 'revert')),
  action_payload   JSONB NOT NULL DEFAULT '{}'::jsonb,
  port             INTEGER,
  base_sha         TEXT NOT NULL DEFAULT '',
  checkpoint_seq   INTEGER NOT NULL DEFAULT 0,
  edited_files     JSONB NOT NULL DEFAULT '[]'::jsonb,
  last_handoff_diff TEXT NOT NULL DEFAULT '',
  last_handoff_at  TIMESTAMPTZ,
  step             TEXT,
  error            TEXT,
  updated_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX chat_dev_sessions_action_idx ON chat_dev_sessions (updated_at) WHERE action IS NOT NULL;
CREATE INDEX chat_dev_sessions_workspace_idx ON chat_dev_sessions (workspace_id);

CREATE TRIGGER chat_dev_sessions_notify_insert AFTER INSERT ON chat_dev_sessions
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'chat_id');
CREATE TRIGGER chat_dev_sessions_notify_update AFTER UPDATE ON chat_dev_sessions
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'chat_id');
CREATE TRIGGER chat_dev_sessions_notify_delete AFTER DELETE ON chat_dev_sessions
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('chat.updated', 'chat_id');

-- +goose Down
DROP TABLE IF EXISTS chat_dev_sessions;
DROP TRIGGER IF EXISTS chat_steers_notify_delete ON chat_steers;
DROP TRIGGER IF EXISTS chat_steers_notify_update ON chat_steers;
DROP TRIGGER IF EXISTS chat_steers_notify_insert ON chat_steers;
ALTER TABLE chat_steers
  DROP CONSTRAINT IF EXISTS chat_steers_end_line_valid,
  DROP CONSTRAINT IF EXISTS chat_steers_line_number_positive,
  DROP COLUMN IF EXISTS hunk_context,
  DROP COLUMN IF EXISTS end_line_number,
  DROP COLUMN IF EXISTS line_number,
  DROP COLUMN IF EXISTS file_path;
