-- +goose Up
-- Per-Wisp choices never change the model or authority of the parent chat.
CREATE TABLE wisp_runtime_settings (
    goal_id uuid PRIMARY KEY REFERENCES goal_runs(id) ON DELETE CASCADE,
    effort text NOT NULL DEFAULT '',
    read_only boolean NOT NULL DEFAULT false
);

-- +goose Down
DROP TABLE wisp_runtime_settings;
