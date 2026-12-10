-- +goose Up
-- Co-Pilot Browser Mode: delegated interactive browser tab observation and
-- gated action commands backed by browser_shares.

ALTER TABLE browser_shares
  ADD COLUMN copilot_enabled boolean NOT NULL DEFAULT false,
  ADD COLUMN copilot_paused boolean NOT NULL DEFAULT false,
  ADD COLUMN copilot_pause_reason text NOT NULL DEFAULT '',
  ADD COLUMN origin_host text NOT NULL DEFAULT '',
  ADD COLUMN som_elements jsonb NOT NULL DEFAULT '[]'::jsonb;

CREATE TABLE browser_copilot_commands (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  share_id uuid NOT NULL REFERENCES browser_shares(id) ON DELETE CASCADE,
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  chat_id uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  persona_id uuid REFERENCES personas(id) ON DELETE SET NULL,
  kind text NOT NULL CHECK (kind IN ('observe', 'click', 'type', 'select', 'scroll', 'wait', 'navigate')),
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'awaiting_approval', 'approved', 'running', 'completed', 'denied', 'failed', 'canceled')),
  gate_reason text NOT NULL DEFAULT '',
  gate_summary text NOT NULL DEFAULT '',
  result jsonb NOT NULL DEFAULT '{}'::jsonb,
  error text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz
);

CREATE INDEX browser_copilot_commands_active_idx
  ON browser_copilot_commands (user_id, status, created_at)
  WHERE status IN ('pending', 'approved', 'awaiting_approval');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON browser_copilot_commands
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_chat_change('browser_copilot.updated', 'chat_id');

CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON browser_copilot_commands
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_chat_change('browser_copilot.updated', 'chat_id');

-- +goose Down
DROP TABLE browser_copilot_commands;
ALTER TABLE browser_shares
  DROP COLUMN som_elements,
  DROP COLUMN origin_host,
  DROP COLUMN copilot_pause_reason,
  DROP COLUMN copilot_paused,
  DROP COLUMN copilot_enabled;
