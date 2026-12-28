-- +goose Up
-- Plan mode: a chat whose turns only read. Each message may switch it, and
-- every turn on the chat (relays, follow-ups, resumes) inherits it, so it is
-- stored on the chat rather than carried by one message.
ALTER TABLE chat_sessions ADD COLUMN plan_mode boolean NOT NULL DEFAULT false;

-- +goose Down
ALTER TABLE chat_sessions DROP COLUMN IF EXISTS plan_mode;
