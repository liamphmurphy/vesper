-- +goose Up
-- Space Coordinator: explicit run purpose, per-space coordinator settings,
-- child-thread tracking (strictly separate from read-only asides' parent_chat_id),
-- post-turn soft token budget caps, completion digests, and Space memory proposals.

ALTER TABLE runs DROP CONSTRAINT runs_purpose_check;
ALTER TABLE runs ADD CONSTRAINT runs_purpose_check
  CHECK (purpose IN ('ticket', 'planning', 'chat', 'research', 'workflow', 'learning', 'space_coordinator'));

ALTER TABLE chat_spaces
  ADD COLUMN coordinator_chat_id uuid REFERENCES chat_sessions(id) ON DELETE SET NULL,
  ADD COLUMN coordinator_default_tier text NOT NULL DEFAULT 'auto'
    CHECK (coordinator_default_tier IN ('auto', 'fast', 'standard', 'deep')),
  ADD COLUMN coordinator_thread_budget_tokens bigint
    CHECK (coordinator_thread_budget_tokens IS NULL OR coordinator_thread_budget_tokens > 0),
  ADD COLUMN coordinator_max_parallel integer NOT NULL DEFAULT 4
    CHECK (coordinator_max_parallel BETWEEN 1 AND 16);

CREATE INDEX idx_chat_spaces_coordinator_chat
  ON chat_spaces (coordinator_chat_id)
  WHERE coordinator_chat_id IS NOT NULL;

ALTER TABLE chat_sessions
  ADD COLUMN parent_coordinator_chat_id uuid REFERENCES chat_sessions(id) ON DELETE SET NULL,
  ADD COLUMN coordinator_state text
    CHECK (coordinator_state IS NULL OR coordinator_state IN ('working', 'waiting_on_you', 'ready_for_review', 'paused_budget', 'resolved')),
  ADD COLUMN coordinator_brief text,
  ADD COLUMN coordinator_tier text
    CHECK (coordinator_tier IS NULL OR coordinator_tier IN ('auto', 'fast', 'standard', 'deep')),
  ADD COLUMN coordinator_resolution_note text,
  ADD COLUMN coordinator_digest jsonb,
  ADD COLUMN token_budget_cap bigint
    CHECK (token_budget_cap IS NULL OR token_budget_cap > 0),
  ADD COLUMN budget_paused_reason text
    CHECK (budget_paused_reason IS NULL OR budget_paused_reason IN ('token_cap', 'rate_limit'));

CREATE INDEX idx_chat_sessions_parent_coordinator
  ON chat_sessions (parent_coordinator_chat_id, updated_at DESC)
  WHERE parent_coordinator_chat_id IS NOT NULL;

CREATE INDEX idx_chat_sessions_coordinator_budget_paused
  ON chat_sessions (space_id, updated_at DESC)
  WHERE parent_coordinator_chat_id IS NOT NULL AND coordinator_state = 'paused_budget' AND NOT archived;

CREATE TABLE space_memory_proposals (
  id                  uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id        uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  space_id            uuid NOT NULL REFERENCES chat_spaces(id) ON DELETE CASCADE,
  user_id             uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  coordinator_chat_id uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  run_id              uuid REFERENCES runs(id) ON DELETE SET NULL,
  title               text NOT NULL CHECK (length(btrim(title)) BETWEEN 1 AND 160),
  fact                text NOT NULL CHECK (length(btrim(fact)) BETWEEN 1 AND 4000),
  why                 text NOT NULL DEFAULT '' CHECK (length(why) <= 1000),
  state               text NOT NULL DEFAULT 'pending'
    CHECK (state IN ('pending', 'approved', 'rejected')),
  memory_id           uuid REFERENCES memories(id) ON DELETE SET NULL,
  created_at          timestamptz NOT NULL DEFAULT now(),
  decided_at          timestamptz
);

CREATE INDEX idx_space_memory_proposals_space
  ON space_memory_proposals (space_id, state, created_at DESC);
CREATE INDEX idx_space_memory_proposals_user_pending
  ON space_memory_proposals (workspace_id, user_id, created_at DESC)
  WHERE state = 'pending';

CREATE TRIGGER realtime_change_ins AFTER INSERT ON space_memory_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'coordinator_chat_id');
CREATE TRIGGER realtime_change_upd AFTER UPDATE ON space_memory_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'coordinator_chat_id');

-- +goose Down
DROP TRIGGER IF EXISTS realtime_change_upd ON space_memory_proposals;
DROP TRIGGER IF EXISTS realtime_change_ins ON space_memory_proposals;
DROP TABLE IF EXISTS space_memory_proposals;

DROP INDEX IF EXISTS idx_chat_sessions_coordinator_budget_paused;
DROP INDEX IF EXISTS idx_chat_sessions_parent_coordinator;
ALTER TABLE chat_sessions
  DROP COLUMN IF EXISTS budget_paused_reason,
  DROP COLUMN IF EXISTS token_budget_cap,
  DROP COLUMN IF EXISTS coordinator_digest,
  DROP COLUMN IF EXISTS coordinator_resolution_note,
  DROP COLUMN IF EXISTS coordinator_tier,
  DROP COLUMN IF EXISTS coordinator_brief,
  DROP COLUMN IF EXISTS coordinator_state,
  DROP COLUMN IF EXISTS parent_coordinator_chat_id;

DROP INDEX IF EXISTS idx_chat_spaces_coordinator_chat;
ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS coordinator_max_parallel,
  DROP COLUMN IF EXISTS coordinator_thread_budget_tokens,
  DROP COLUMN IF EXISTS coordinator_default_tier,
  DROP COLUMN IF EXISTS coordinator_chat_id;

ALTER TABLE runs DROP CONSTRAINT runs_purpose_check;
ALTER TABLE runs ADD CONSTRAINT runs_purpose_check
  CHECK (purpose IN ('ticket', 'planning', 'chat', 'research', 'workflow', 'learning'));
