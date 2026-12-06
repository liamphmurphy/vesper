-- +goose Up
-- Drop all Work-mode-only tables (tickets, epics, planning_sessions, projects,
-- labels, saved_views, comments, activity_events, plan_steps, metric_snapshots,
-- agent_project_overrides, and join tables) and remove their dead columns from
-- live tables. The live agents/agent_tokens decoupling happens in the follow-up
-- PR so auth/run refactoring stays isolated from this schema drop.

-- 1. Clean any leftover Work-mode rows from live tables before dropping columns.
DELETE FROM approval_requests WHERE ticket_id IS NOT NULL OR chat_id IS NULL;
DELETE FROM run_checkpoints WHERE ticket_id IS NOT NULL;
DELETE FROM knowledge_links WHERE source_ticket_id IS NOT NULL;
DELETE FROM runs WHERE purpose IN ('ticket', 'planning') OR ticket_id IS NOT NULL;
DELETE FROM secrets WHERE project_id IS NOT NULL;

-- 2. Drop Work-mode columns and constraints on live tables.
ALTER TABLE runs
  DROP CONSTRAINT IF EXISTS runs_purpose_ticket_check,
  DROP CONSTRAINT IF EXISTS runs_purpose_check;
DROP INDEX IF EXISTS runs_one_active_per_ticket;
DROP INDEX IF EXISTS runs_parent_idx;
ALTER TABLE runs
  DROP COLUMN IF EXISTS ticket_id,
  DROP COLUMN IF EXISTS parent_run_id,
  DROP COLUMN IF EXISTS contract,
  DROP COLUMN IF EXISTS checks,
  DROP COLUMN IF EXISTS checks_ms;
ALTER TABLE runs
  ADD CONSTRAINT runs_purpose_check
    CHECK (purpose IN ('chat', 'space_coordinator', 'workflow', 'research', 'learning'));

ALTER TABLE approval_requests
  DROP CONSTRAINT IF EXISTS approval_requests_owner_check;
DROP INDEX IF EXISTS approval_requests_ticket_idx;
ALTER TABLE approval_requests
  DROP COLUMN IF EXISTS ticket_id;
ALTER TABLE approval_requests
  ADD CONSTRAINT approval_requests_owner_check CHECK (chat_id IS NOT NULL);

ALTER TABLE run_checkpoints
  DROP COLUMN IF EXISTS ticket_id;

ALTER TABLE knowledge_links
  DROP COLUMN IF EXISTS source_ticket_id;

ALTER TABLE artifacts
  DROP CONSTRAINT IF EXISTS artifacts_project_required;
DROP INDEX IF EXISTS artifacts_project_idx;
ALTER TABLE artifacts
  DROP COLUMN IF EXISTS project_id,
  DROP COLUMN IF EXISTS epic_id;

DROP INDEX IF EXISTS chat_sessions_list;
ALTER TABLE chat_sessions
  DROP COLUMN IF EXISTS project_id;
CREATE INDEX chat_sessions_list
  ON chat_sessions (workspace_id, created_by, COALESCE(last_message_at, created_at) DESC, id DESC)
  WHERE NOT archived;

ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS project_id;

ALTER TABLE design_settings
  DROP COLUMN IF EXISTS project_id;

ALTER TABLE scheduled_tasks
  DROP COLUMN IF EXISTS project_id;

DROP INDEX IF EXISTS secrets_name_key;
ALTER TABLE secrets
  DROP COLUMN IF EXISTS project_id;
CREATE UNIQUE INDEX secrets_name_key ON secrets (workspace_id, name);

ALTER TABLE semantic_embeddings
  DROP COLUMN IF EXISTS project_id;

ALTER TABLE workflow_runs
  DROP COLUMN IF EXISTS project_id;

ALTER TABLE personas
  DROP COLUMN IF EXISTS ticket_edits;

ALTER TABLE skill_proposals
  DROP COLUMN IF EXISTS project_key;

ALTER TABLE workspaces
  DROP COLUMN IF EXISTS max_parallel_delegations;

-- 3. Drop Work-mode-only tables (children before parents).
DROP TABLE IF EXISTS agent_project_overrides;
DROP TABLE IF EXISTS chat_ticket_runs;
DROP TABLE IF EXISTS ticket_change_requests;
DROP TABLE IF EXISTS design_frame_links;
DROP TABLE IF EXISTS ticket_artifacts;
DROP TABLE IF EXISTS ticket_dependencies;
DROP TABLE IF EXISTS ticket_labels;
DROP TABLE IF EXISTS acceptance_criteria;
DROP TABLE IF EXISTS comments;
DROP TABLE IF EXISTS activity_events;
DROP TABLE IF EXISTS plan_steps;
DROP TABLE IF EXISTS planning_sessions;
DROP TABLE IF EXISTS epic_criteria;
DROP TABLE IF EXISTS tickets;
DROP TABLE IF EXISTS epics;
DROP TABLE IF EXISTS labels;
DROP TABLE IF EXISTS saved_views;
DROP TABLE IF EXISTS metric_snapshots;
DROP TABLE IF EXISTS projects;

DROP FUNCTION IF EXISTS public.notify_ticket_epic_change();

-- +goose Down
-- Dropping retired Work-mode tables is intentionally irreversible.
SELECT 1;
