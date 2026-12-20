-- +goose Up
CREATE TABLE wisp_drafts (
    run_id uuid PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    request_key uuid NOT NULL,
    request jsonb NOT NULL,
    grant_id uuid NOT NULL,
    chat_id uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    deadline timestamptz NOT NULL DEFAULT (clock_timestamp() + interval '30 seconds'),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','ready','failed','expired')),
    proposal_id uuid REFERENCES goal_proposals(id) ON DELETE SET NULL,
    character_svg text,
    UNIQUE (workspace_id, user_id, request_key)
);
CREATE INDEX wisp_drafts_deadline ON wisp_drafts (deadline) WHERE status='pending';

-- +goose Down
DROP TABLE wisp_drafts;
