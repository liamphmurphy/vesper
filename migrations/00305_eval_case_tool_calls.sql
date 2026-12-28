-- +goose Up
-- Record which tools each Eval Lab case's turn called. The eval chat is
-- deleted after scoring, so without this an A/B on tool behavior can't show
-- whether the tool under test was ever used.
ALTER TABLE eval_case_results
  ADD COLUMN IF NOT EXISTS tool_calls_json jsonb NOT NULL DEFAULT '[]'::jsonb;

-- +goose Down
ALTER TABLE eval_case_results DROP COLUMN IF EXISTS tool_calls_json;
