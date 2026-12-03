-- +goose Up
-- Persona-level PR Quality Gates, per-repository gate overrides, verification
-- receipts on push requests, chat gate-settings proposals, and ephemeral
-- in-turn workspace gate jobs.

ALTER TABLE personas
  ADD COLUMN pr_gates jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE repository_push_policies
  ADD COLUMN gate_config jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE push_requests
  ADD COLUMN gate_report jsonb;

CREATE TABLE pr_gate_proposals (
  id                uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id      uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id           uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  chat_id           uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  run_id            uuid REFERENCES runs(id) ON DELETE SET NULL,
  proposed_by       uuid REFERENCES personas(id) ON DELETE SET NULL,
  target_persona_id uuid REFERENCES personas(id) ON DELETE CASCADE,
  proposed_pr_gates jsonb,
  repository        text,
  proposed_repo_cfg jsonb,
  summary           text NOT NULL DEFAULT '' CHECK (length(summary) <= 800),
  state             text NOT NULL DEFAULT 'pending'
    CHECK (state IN ('pending', 'approved', 'declined', 'superseded')),
  created_at        timestamptz NOT NULL DEFAULT now(),
  decided_at        timestamptz,
  CHECK (
    (target_persona_id IS NOT NULL AND proposed_pr_gates IS NOT NULL)
    OR (repository IS NOT NULL AND length(btrim(repository)) > 0 AND proposed_repo_cfg IS NOT NULL)
  )
);
CREATE INDEX pr_gate_proposals_chat ON pr_gate_proposals (chat_id, created_at);
CREATE INDEX pr_gate_proposals_pending_idx ON pr_gate_proposals (chat_id) WHERE state = 'pending';
CREATE TRIGGER realtime_change_ins AFTER INSERT ON pr_gate_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');
CREATE TRIGGER realtime_change_upd AFTER UPDATE ON pr_gate_proposals
  REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
  EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

-- Ephemeral in-turn workspace jobs claimed by the runner during a chat turn
-- (infer_repo_gates, run_pr_gates). Excluded from instance export/import.
CREATE TABLE pr_gate_jobs (
  id           uuid PRIMARY KEY DEFAULT uuid_v7(),
  run_id       uuid NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
  op           text NOT NULL CHECK (op IN ('infer', 'run')),
  params       jsonb NOT NULL DEFAULT '{}'::jsonb,
  status       text NOT NULL DEFAULT 'queued'
    CHECK (status IN ('queued', 'running', 'completed', 'failed', 'canceled')),
  result       jsonb,
  error        text NOT NULL DEFAULT '',
  created_at   timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz
);
CREATE INDEX pr_gate_jobs_run_queued ON pr_gate_jobs (run_id, created_at, id) WHERE status = 'queued';

-- +goose Down
DROP INDEX IF EXISTS pr_gate_jobs_run_queued;
DROP TABLE IF EXISTS pr_gate_jobs;
DROP TRIGGER IF EXISTS realtime_change_upd ON pr_gate_proposals;
DROP TRIGGER IF EXISTS realtime_change_ins ON pr_gate_proposals;
DROP INDEX IF EXISTS pr_gate_proposals_pending_idx;
DROP INDEX IF EXISTS pr_gate_proposals_chat;
DROP TABLE IF EXISTS pr_gate_proposals;
ALTER TABLE push_requests DROP COLUMN IF EXISTS gate_report;
ALTER TABLE repository_push_policies DROP COLUMN IF EXISTS gate_config;
ALTER TABLE personas DROP COLUMN IF EXISTS pr_gates;
