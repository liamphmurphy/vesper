-- +goose Up
-- Only an explicit GitHub reconnect may request workflow access.
ALTER TABLE sign_ins ADD COLUMN github_workflow boolean NOT NULL DEFAULT false
    CHECK (NOT github_workflow OR provider = 'github');

-- +goose Down
ALTER TABLE sign_ins DROP COLUMN github_workflow;
