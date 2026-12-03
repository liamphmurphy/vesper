-- +goose Up
-- OpenClaw #4: Composable Capability Profiles across Spaces, Triggers, and Messaging Bridges.

ALTER TABLE chat_spaces
    ADD COLUMN IF NOT EXISTS capability_profile TEXT NOT NULL DEFAULT 'full_workbench';

ALTER TABLE workflow_triggers
    ADD COLUMN IF NOT EXISTS capability_profile TEXT NOT NULL DEFAULT 'propose_only';

ALTER TABLE messaging_bridge_configs
    ADD COLUMN IF NOT EXISTS capability_profile TEXT NOT NULL DEFAULT 'propose_only';

-- +goose Down
ALTER TABLE messaging_bridge_configs DROP COLUMN IF EXISTS capability_profile;
ALTER TABLE workflow_triggers DROP COLUMN IF EXISTS capability_profile;
ALTER TABLE chat_spaces DROP COLUMN IF EXISTS capability_profile;
