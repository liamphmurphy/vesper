-- +goose Up
-- Optional per-run Code Mode override (NULL = persona default, true = run_script
-- enabled, false = sequential MCP baseline) so one persona can run both arms of
-- a Code Mode A/B benchmark in Eval Lab.
ALTER TABLE eval_runs
  ADD COLUMN code_mode boolean;

-- +goose Down
ALTER TABLE eval_runs
  DROP COLUMN IF EXISTS code_mode;
