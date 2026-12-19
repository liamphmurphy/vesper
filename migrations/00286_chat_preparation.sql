-- +goose Up
ALTER TABLE chat_sessions ADD COLUMN preparation_expires_at timestamptz;
CREATE INDEX chat_preparation_expiry ON chat_sessions(preparation_expires_at)
    WHERE preparation_expires_at IS NOT NULL;
ALTER TABLE agent_tokens ADD COLUMN preparation_only boolean NOT NULL DEFAULT false;
-- +goose Down
UPDATE agent_tokens SET revoked_at=now() WHERE preparation_only AND revoked_at IS NULL;
ALTER TABLE agent_tokens DROP COLUMN preparation_only;
ALTER TABLE chat_sessions DROP COLUMN preparation_expires_at;
