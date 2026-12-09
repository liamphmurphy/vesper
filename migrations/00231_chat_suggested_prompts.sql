-- +goose Up
ALTER TABLE chat_messages
  ADD COLUMN IF NOT EXISTS suggested_prompts jsonb NOT NULL DEFAULT '[]'::jsonb;

ALTER TABLE personas
  ADD COLUMN IF NOT EXISTS suggest_followups boolean NOT NULL DEFAULT true;

ALTER TABLE persona_proposals
  ADD COLUMN IF NOT EXISTS suggest_followups boolean NOT NULL DEFAULT true;

-- +goose Down
ALTER TABLE persona_proposals
  DROP COLUMN IF EXISTS suggest_followups;

ALTER TABLE personas
  DROP COLUMN IF EXISTS suggest_followups;

ALTER TABLE chat_messages
  DROP COLUMN IF EXISTS suggested_prompts;
