-- +goose Up
-- Remove Code Mode (run_script): an A/B in Eval Lab found it no faster and
-- no cheaper than ordinary tool calls on any harness, so the per-persona
-- switch and Eval Lab's per-run override go with it. Past "script" run
-- events stay, so old transcripts still show what their scripts called.
ALTER TABLE personas DROP COLUMN IF EXISTS code_mode;
ALTER TABLE eval_runs DROP COLUMN IF EXISTS code_mode;

-- +goose Down
ALTER TABLE personas
  ADD COLUMN IF NOT EXISTS code_mode boolean NOT NULL DEFAULT true;
ALTER TABLE eval_runs
  ADD COLUMN IF NOT EXISTS code_mode boolean;
