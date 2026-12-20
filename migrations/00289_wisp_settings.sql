-- +goose Up
-- A missing grant always means Off. Grants are local to this installation.
CREATE TABLE wisp_settings (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    enabled boolean NOT NULL DEFAULT false,
    granted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    grant_id uuid NOT NULL DEFAULT uuid_v7(),
    revision bigint NOT NULL CHECK (revision > 0),
    PRIMARY KEY (workspace_id, user_id)
);

ALTER TABLE goal_iterations ADD COLUMN wisp_grant uuid;

-- +goose Down
ALTER TABLE goal_iterations DROP COLUMN wisp_grant;
DROP TABLE wisp_settings;
