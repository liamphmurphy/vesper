-- +goose Up
-- Whether a turn ran in Plan mode. The chat's plan_mode is only its current
-- setting; the transcript marks each reply by the mode its own turn ran
-- under, copied from the run's spec when the turn starts.
ALTER TABLE run_turns ADD COLUMN plan_mode boolean NOT NULL DEFAULT false;

-- +goose Down
ALTER TABLE run_turns DROP COLUMN IF EXISTS plan_mode;
