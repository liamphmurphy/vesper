-- +goose Up
-- Code Mode (run_script) is on for every persona unless the person turns it off.
ALTER TABLE personas
  ADD COLUMN IF NOT EXISTS code_mode boolean NOT NULL DEFAULT true;

-- +goose Down
ALTER TABLE personas
  DROP COLUMN IF EXISTS code_mode;
