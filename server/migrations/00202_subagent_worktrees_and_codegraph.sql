-- +goose Up
-- Ephemeral git worktree isolation metadata on subagent_jobs and in-turn
-- structural symbol graph queries claimed by the runner.
-- Both tables are ephemeral runtime state excluded from transfer exports.

ALTER TABLE subagent_jobs
  ADD COLUMN isolated boolean NOT NULL DEFAULT false,
  ADD COLUMN merge_status text NOT NULL DEFAULT '',
  ADD COLUMN files_changed integer NOT NULL DEFAULT 0,
  ADD COLUMN lines_added integer NOT NULL DEFAULT 0,
  ADD COLUMN lines_removed integer NOT NULL DEFAULT 0,
  ADD COLUMN conflict_files jsonb NOT NULL DEFAULT '[]'::jsonb,
  ADD COLUMN diff_patch text NOT NULL DEFAULT '';

CREATE TABLE codegraph_queries (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  run_id       uuid NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
  op           text NOT NULL CHECK (op IN ('symbols', 'definition', 'callers')),
  params       jsonb NOT NULL DEFAULT '{}'::jsonb,
  status       text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'running', 'completed', 'failed', 'canceled')),
  result       jsonb NOT NULL DEFAULT '{}'::jsonb,
  error        text NOT NULL DEFAULT '',
  created_at   timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz
);

CREATE INDEX codegraph_queries_run_queued_idx
  ON codegraph_queries (run_id, status, created_at)
  WHERE status = 'queued';

-- +goose Down
DROP TABLE IF EXISTS codegraph_queries;

ALTER TABLE subagent_jobs
  DROP COLUMN IF EXISTS diff_patch,
  DROP COLUMN IF EXISTS conflict_files,
  DROP COLUMN IF EXISTS lines_removed,
  DROP COLUMN IF EXISTS lines_added,
  DROP COLUMN IF EXISTS files_changed,
  DROP COLUMN IF EXISTS merge_status,
  DROP COLUMN IF EXISTS isolated;
