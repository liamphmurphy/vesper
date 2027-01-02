-- +goose Up
-- Opt-in Persona Streams: enabled by default only for the default persona;
-- other personas stay hidden from Persona Streams until the user enables them.

ALTER TABLE personas
    ADD COLUMN stream_enabled boolean NOT NULL DEFAULT false;

UPDATE personas
    SET stream_enabled = true
    WHERE is_default;

-- +goose Down
ALTER TABLE personas
    DROP COLUMN stream_enabled;
