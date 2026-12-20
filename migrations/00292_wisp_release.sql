-- +goose Up
ALTER TABLE wisp_settings ADD COLUMN auto_release boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT wisp_auto_requires_consent CHECK (enabled OR NOT auto_release);

-- The originating client must keep Undo on screen and confirm after the deadline.
-- There is intentionally no server job to run abandoned countdowns.
ALTER TABLE wisp_drafts ADD COLUMN auto_revision bigint,
    ADD COLUMN release_after timestamptz,
    ADD COLUMN released_goal_id uuid REFERENCES goal_runs(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX wisp_draft_proposal ON wisp_drafts(proposal_id) WHERE proposal_id IS NOT NULL;
CREATE UNIQUE INDEX wisp_draft_release ON wisp_drafts(released_goal_id) WHERE released_goal_id IS NOT NULL;

-- +goose Down
ALTER TABLE wisp_drafts DROP COLUMN released_goal_id, DROP COLUMN release_after, DROP COLUMN auto_revision;
DROP INDEX wisp_draft_proposal;
ALTER TABLE wisp_settings DROP COLUMN auto_release;
