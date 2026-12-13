-- +goose Up
-- Per-chat execution backends: a chat runs in a microVM (the default) or on
-- the person's own machine through an enrolled host runner node. Only chats
-- can run on host, and only turns started by the person's own messages.
-- See Knowledge: Architecture/Per-chat execution backends: opt-in host runner.

ALTER TABLE chat_spaces
  ADD COLUMN default_backend text NOT NULL DEFAULT 'microvm'
    CHECK (default_backend IN ('microvm', 'host')),
  ADD COLUMN host_node_id text REFERENCES runner_nodes(id) ON DELETE SET NULL,
  ADD COLUMN host_locked boolean NOT NULL DEFAULT false,
  ADD COLUMN host_approval_mode text NOT NULL DEFAULT 'prompt'
    CHECK (host_approval_mode IN ('prompt', 'yolo'));

-- A Space locked to microVM can't default to host.
ALTER TABLE chat_spaces
  ADD CONSTRAINT chat_spaces_host_locked_microvm
    CHECK (NOT host_locked OR default_backend = 'microvm');

ALTER TABLE chat_sessions
  ADD COLUMN backend_override text
    CHECK (backend_override IN ('microvm', 'host')),
  ADD COLUMN host_node_id text REFERENCES runner_nodes(id) ON DELETE SET NULL,
  ADD COLUMN host_approval_mode text
    CHECK (host_approval_mode IN ('prompt', 'yolo')),
  -- Tool calls the person allowed for the rest of this chat on host:
  -- [{"tool": "Bash", "program": "spctl"}, {"tool": "Write", "program": ""}].
  ADD COLUMN host_tool_allows jsonb NOT NULL DEFAULT '[]'::jsonb;

-- A persona asking to move its chat to host; the person approves or declines
-- it on a card. Switching back to microVM never needs a proposal.
CREATE TABLE execution_backend_proposals (
  id            uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  chat_id       uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  run_id        uuid REFERENCES runs(id) ON DELETE SET NULL,
  proposed_by   uuid REFERENCES personas(id) ON DELETE SET NULL,
  backend       text NOT NULL DEFAULT 'host' CHECK (backend IN ('host')),
  host_node_id  text REFERENCES runner_nodes(id) ON DELETE SET NULL,
  reason        text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 800),
  approval_mode text NOT NULL DEFAULT 'prompt'
    CHECK (approval_mode IN ('prompt', 'yolo')),
  state         text NOT NULL DEFAULT 'pending'
    CHECK (state IN ('pending', 'approved', 'declined', 'superseded')),
  created_at    timestamptz NOT NULL DEFAULT now(),
  decided_at    timestamptz
);
CREATE INDEX execution_backend_proposals_chat
  ON execution_backend_proposals (chat_id, created_at);
CREATE INDEX execution_backend_proposals_pending_idx
  ON execution_backend_proposals (chat_id) WHERE state = 'pending';
CREATE TRIGGER realtime_change_ins AFTER INSERT ON execution_backend_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');
CREATE TRIGGER realtime_change_upd AFTER UPDATE ON execution_backend_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

-- +goose Down
DROP TABLE IF EXISTS execution_backend_proposals;
ALTER TABLE chat_sessions
  DROP COLUMN IF EXISTS host_tool_allows,
  DROP COLUMN IF EXISTS host_approval_mode,
  DROP COLUMN IF EXISTS host_node_id,
  DROP COLUMN IF EXISTS backend_override;
ALTER TABLE chat_spaces DROP CONSTRAINT IF EXISTS chat_spaces_host_locked_microvm;
ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS host_approval_mode,
  DROP COLUMN IF EXISTS host_locked,
  DROP COLUMN IF EXISTS host_node_id,
  DROP COLUMN IF EXISTS default_backend;
