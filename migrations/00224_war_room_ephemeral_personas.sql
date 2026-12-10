-- +goose Up
-- Store session-scoped temporary (ephemeral) personas on War Room sessions so users
-- can spin up ad-hoc adversarial panels without creating persistent personas first.
ALTER TABLE war_room_sessions
  ADD COLUMN IF NOT EXISTS ephemeral_personas_json jsonb NOT NULL DEFAULT '[]'::jsonb;

-- +goose Down
ALTER TABLE war_room_sessions
  DROP COLUMN IF EXISTS ephemeral_personas_json;
