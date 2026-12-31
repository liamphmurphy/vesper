-- +goose Up
-- Persona Streams and Persona-owned Background Tasks (replaces standalone Wisps).
-- Each Persona gets at most one active continuous Stream per user, and
-- standing/background tasks link to their owning Persona's Stream via
-- `parent_stream_chat_id` while running in isolated hidden worker chats.

ALTER TABLE chat_sessions
    ADD COLUMN is_stream boolean NOT NULL DEFAULT false,
    ADD COLUMN stream_session_rolled_at timestamptz;

CREATE UNIQUE INDEX chat_sessions_persona_stream_uidx
    ON chat_sessions (workspace_id, created_by, persona_id)
    WHERE is_stream AND NOT archived AND persona_id IS NOT NULL;

ALTER TABLE goal_runs
    ADD COLUMN parent_stream_chat_id uuid REFERENCES chat_sessions(id) ON DELETE SET NULL;

ALTER TABLE goal_runs DROP CONSTRAINT goal_runs_surface_check;
ALTER TABLE goal_runs ADD CONSTRAINT goal_runs_surface_check
    CHECK (surface IN ('chat', 'wisp', 'persona_task'));

UPDATE goal_runs SET surface = 'persona_task' WHERE surface = 'wisp';

CREATE INDEX goal_runs_parent_stream_idx
    ON goal_runs (parent_stream_chat_id, status)
    WHERE parent_stream_chat_id IS NOT NULL;

DROP TABLE wisp_characters;

-- +goose Down
CREATE TABLE wisp_characters (
    goal_id uuid PRIMARY KEY REFERENCES goal_runs(id) ON DELETE CASCADE,
    character_svg text NOT NULL CHECK (octet_length(character_svg) BETWEEN 1 AND 32768)
);

DROP INDEX goal_runs_parent_stream_idx;
UPDATE goal_runs SET surface = 'wisp' WHERE surface = 'persona_task';
ALTER TABLE goal_runs DROP CONSTRAINT goal_runs_surface_check;
ALTER TABLE goal_runs ADD CONSTRAINT goal_runs_surface_check
    CHECK (surface IN ('chat', 'wisp'));
ALTER TABLE goal_runs DROP COLUMN parent_stream_chat_id;

DROP INDEX chat_sessions_persona_stream_uidx;
ALTER TABLE chat_sessions
    DROP COLUMN stream_session_rolled_at,
    DROP COLUMN is_stream;
