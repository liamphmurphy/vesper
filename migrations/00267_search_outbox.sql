-- +goose Up
-- The unified search engine (vesper-search, Tantivy) keeps its index as a
-- cache of Postgres. Every write to a searchable table queues the row's id
-- here through a trigger, so imports, migrations and future write paths are
-- covered without calls in each one; the server's search worker indexes the
-- current rows and deletes what it handled. Only ids travel: the worker loads
-- the row itself, so a queued id whose row is gone becomes a delete.
CREATE TABLE search_outbox (
    id          BIGSERIAL PRIMARY KEY,
    kind        TEXT NOT NULL,
    source_id   UUID NOT NULL,
    enqueued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Which build of the index matches this database. A fresh, imported or
-- restored database has no row (or another generation), and the server
-- rebuilds the index from Postgres instead of trusting a stale one.
CREATE TABLE search_index_state (
    singleton      BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    generation     UUID NOT NULL,
    schema_version INT4 NOT NULL,
    built_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- TG_ARGV[0] is the search kind. One notification per transaction: Postgres
-- folds identical payloads, and the worker drains the whole queue anyway.
-- +goose StatementBegin
CREATE FUNCTION search_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO search_outbox (kind, source_id) VALUES (TG_ARGV[0], OLD.id);
    ELSE
        INSERT INTO search_outbox (kind, source_id) VALUES (TG_ARGV[0], NEW.id);
    END IF;
    PERFORM pg_notify('search_outbox', '');
    RETURN NULL;
END $$;
-- +goose StatementEnd

-- An artifact's aliases are part of its searchable path.
-- +goose StatementBegin
CREATE FUNCTION search_enqueue_artifact_alias() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        INSERT INTO search_outbox (kind, source_id) VALUES ('artifact', OLD.artifact_id);
    ELSE
        INSERT INTO search_outbox (kind, source_id) VALUES ('artifact', NEW.artifact_id);
    END IF;
    PERFORM pg_notify('search_outbox', '');
    RETURN NULL;
END $$;
-- +goose StatementEnd

-- A chat that stops (or starts) being temporary, or changes hands, changes
-- whether its messages and canvases are indexed and who may find them.
-- +goose StatementBegin
CREATE FUNCTION search_enqueue_chat_children() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO search_outbox (kind, source_id)
        SELECT 'message', m.id FROM chat_messages m WHERE m.session_id = NEW.id;
    INSERT INTO search_outbox (kind, source_id)
        SELECT 'canvas', cv.id FROM chat_canvases cv WHERE cv.session_id = NEW.id;
    PERFORM pg_notify('search_outbox', '');
    RETURN NULL;
END $$;
-- +goose StatementEnd

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON chat_messages
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('message');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON chat_messages
    FOR EACH ROW WHEN (OLD.role IS DISTINCT FROM NEW.role OR OLD.body_md IS DISTINCT FROM NEW.body_md OR OLD.session_id IS DISTINCT FROM NEW.session_id)
    EXECUTE FUNCTION search_enqueue('message');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON chat_sessions
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('chat');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON chat_sessions
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.created_by IS DISTINCT FROM NEW.created_by OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id OR OLD.temporary IS DISTINCT FROM NEW.temporary)
    EXECUTE FUNCTION search_enqueue('chat');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON artifacts
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('artifact');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON artifacts
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.summary IS DISTINCT FROM NEW.summary OR OLD.search_text IS DISTINCT FROM NEW.search_text OR OLD.path IS DISTINCT FROM NEW.path OR OLD.audience IS DISTINCT FROM NEW.audience OR OLD.owner_user_id IS DISTINCT FROM NEW.owner_user_id OR OLD.type IS DISTINCT FROM NEW.type OR OLD.current_version_id IS DISTINCT FROM NEW.current_version_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('artifact');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON memories
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('memory');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON memories
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.summary IS DISTINCT FROM NEW.summary OR OLD.body IS DISTINCT FROM NEW.body OR OLD.tags IS DISTINCT FROM NEW.tags OR OLD.type IS DISTINCT FROM NEW.type OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('memory');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON meeting_recordings
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('recording');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON meeting_recordings
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.transcript_text IS DISTINCT FROM NEW.transcript_text OR OLD.summary_md IS DISTINCT FROM NEW.summary_md OR OLD.notes_md IS DISTINCT FROM NEW.notes_md OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('recording');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON mail_messages
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('mail');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON mail_messages
    FOR EACH ROW WHEN (OLD.subject IS DISTINCT FROM NEW.subject OR OLD.from_name IS DISTINCT FROM NEW.from_name OR OLD.from_email IS DISTINCT FROM NEW.from_email OR OLD.snippet IS DISTINCT FROM NEW.snippet OR OLD.thread_key IS DISTINCT FROM NEW.thread_key OR OLD.folder IS DISTINCT FROM NEW.folder OR OLD.account_id IS DISTINCT FROM NEW.account_id OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('mail');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON library_items
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('library');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON library_items
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.filename IS DISTINCT FROM NEW.filename OR OLD.summary IS DISTINCT FROM NEW.summary OR OLD.note IS DISTINCT FROM NEW.note OR OLD.detail IS DISTINCT FROM NEW.detail OR OLD.url IS DISTINCT FROM NEW.url OR OLD.site IS DISTINCT FROM NEW.site OR OLD.kind IS DISTINCT FROM NEW.kind OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('library');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON chat_canvases
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('canvas');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON chat_canvases
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.kind IS DISTINCT FROM NEW.kind OR OLD.session_id IS DISTINCT FROM NEW.session_id)
    EXECUTE FUNCTION search_enqueue('canvas');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON chat_spaces
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('space');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON chat_spaces
    FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name OR OLD.description IS DISTINCT FROM NEW.description OR OLD.app IS DISTINCT FROM NEW.app OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('space');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON personas
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('persona');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON personas
    FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('persona');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON workflows
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('workflow');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON workflows
    FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name OR OLD.description IS DISTINCT FROM NEW.description OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('workflow');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON learning_courses
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('course');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON learning_courses
    FOR EACH ROW WHEN (OLD.topic IS DISTINCT FROM NEW.topic OR OLD.goal IS DISTINCT FROM NEW.goal OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('course');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON scheduled_tasks
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('scheduled');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON scheduled_tasks
    FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name OR OLD.instructions IS DISTINCT FROM NEW.instructions OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('scheduled');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON agents
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('agent');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON agents
    FOR EACH ROW WHEN (OLD.name IS DISTINCT FROM NEW.name OR OLD.handle IS DISTINCT FROM NEW.handle OR OLD.role IS DISTINCT FROM NEW.role OR OLD.specialty IS DISTINCT FROM NEW.specialty OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('agent');

CREATE TRIGGER search_outbox_alias AFTER INSERT OR UPDATE OR DELETE ON artifact_aliases
    FOR EACH ROW EXECUTE FUNCTION search_enqueue_artifact_alias();
CREATE TRIGGER search_outbox_children AFTER UPDATE ON chat_sessions
    FOR EACH ROW WHEN (OLD.temporary IS DISTINCT FROM NEW.temporary
        OR OLD.created_by IS DISTINCT FROM NEW.created_by
        OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue_chat_children();

-- +goose Down
DROP TRIGGER search_outbox_upd ON chat_messages;
DROP TRIGGER search_outbox_ins_del ON chat_messages;
DROP TRIGGER search_outbox_upd ON chat_sessions;
DROP TRIGGER search_outbox_ins_del ON chat_sessions;
DROP TRIGGER search_outbox_upd ON artifacts;
DROP TRIGGER search_outbox_ins_del ON artifacts;
DROP TRIGGER search_outbox_upd ON memories;
DROP TRIGGER search_outbox_ins_del ON memories;
DROP TRIGGER search_outbox_upd ON meeting_recordings;
DROP TRIGGER search_outbox_ins_del ON meeting_recordings;
DROP TRIGGER search_outbox_upd ON mail_messages;
DROP TRIGGER search_outbox_ins_del ON mail_messages;
DROP TRIGGER search_outbox_upd ON library_items;
DROP TRIGGER search_outbox_ins_del ON library_items;
DROP TRIGGER search_outbox_upd ON chat_canvases;
DROP TRIGGER search_outbox_ins_del ON chat_canvases;
DROP TRIGGER search_outbox_upd ON chat_spaces;
DROP TRIGGER search_outbox_ins_del ON chat_spaces;
DROP TRIGGER search_outbox_upd ON personas;
DROP TRIGGER search_outbox_ins_del ON personas;
DROP TRIGGER search_outbox_upd ON workflows;
DROP TRIGGER search_outbox_ins_del ON workflows;
DROP TRIGGER search_outbox_upd ON learning_courses;
DROP TRIGGER search_outbox_ins_del ON learning_courses;
DROP TRIGGER search_outbox_upd ON scheduled_tasks;
DROP TRIGGER search_outbox_ins_del ON scheduled_tasks;
DROP TRIGGER search_outbox_upd ON agents;
DROP TRIGGER search_outbox_ins_del ON agents;
DROP TRIGGER search_outbox_children ON chat_sessions;
DROP TRIGGER search_outbox_alias ON artifact_aliases;
DROP FUNCTION search_enqueue_chat_children();
DROP FUNCTION search_enqueue_artifact_alias();
DROP FUNCTION search_enqueue();
DROP TABLE search_index_state;
DROP TABLE search_outbox;
