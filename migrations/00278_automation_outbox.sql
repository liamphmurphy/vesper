-- +goose Up
-- Event automations (workflow triggers, and Wisps after them) fire from rows
-- written in other services: a person's Knowledge save, a Mail Butler triage
-- decision, a recording reaching 'ready', a fresh GitHub PR approval. Every
-- such write queues its row id here through a trigger, so each of the many
-- places that build those services is covered without a call in each one
-- (the in-process callbacks they used to carry were never wired after the Go
-- port). The automation worker turns each id into an event, fires matching
-- triggers and deletes what it handled. Only ids travel: the worker loads the
-- row itself, so a queued id whose row is gone is dropped.
--
-- Import disables user triggers, so restoring an archive queues nothing.
CREATE TABLE automation_outbox (
    id          BIGSERIAL PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('knowledge_updated', 'mail_matched', 'recording_finished', 'pr_event')),
    source_id   UUID NOT NULL,
    enqueued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- TG_ARGV[0] is the trigger kind.
-- +goose StatementBegin
CREATE FUNCTION automation_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO automation_outbox (kind, source_id) VALUES (TG_ARGV[0], NEW.id);
    RETURN NULL;
END $$;
-- +goose StatementEnd

-- A person's published page save. Saves written by automations and workflows
-- carry an "Automation:" or "Workflow:" note and are skipped, so a workflow
-- that writes a page cannot re-trigger itself.
CREATE TRIGGER automation_outbox_ins AFTER INSERT ON artifact_versions
    FOR EACH ROW
    WHEN (NEW.created_by_type = 'user' AND NEW.state = 'published'
          AND NEW.note NOT LIKE 'Automation:%' AND NEW.note NOT LIKE 'Workflow:%')
    EXECUTE FUNCTION automation_enqueue('knowledge_updated');

CREATE TRIGGER automation_outbox_ins AFTER INSERT ON mail_triage_log
    FOR EACH ROW EXECUTE FUNCTION automation_enqueue('mail_matched');

CREATE TRIGGER automation_outbox_upd AFTER UPDATE ON meeting_recordings
    FOR EACH ROW
    WHEN (NEW.status = 'ready' AND OLD.status IS DISTINCT FROM 'ready')
    EXECUTE FUNCTION automation_enqueue('recording_finished');

-- The approval poller upserts one row per approved PR; a newer approving
-- review moves approved_at.
CREATE TRIGGER automation_outbox_ins AFTER INSERT ON github_pr_approvals
    FOR EACH ROW EXECUTE FUNCTION automation_enqueue('pr_event');
CREATE TRIGGER automation_outbox_upd AFTER UPDATE ON github_pr_approvals
    FOR EACH ROW
    WHEN (OLD.approved_at IS DISTINCT FROM NEW.approved_at)
    EXECUTE FUNCTION automation_enqueue('pr_event');

-- +goose Down
DROP TRIGGER automation_outbox_upd ON github_pr_approvals;
DROP TRIGGER automation_outbox_ins ON github_pr_approvals;
DROP TRIGGER automation_outbox_upd ON meeting_recordings;
DROP TRIGGER automation_outbox_ins ON mail_triage_log;
DROP TRIGGER automation_outbox_ins ON artifact_versions;
DROP FUNCTION automation_enqueue();
DROP TABLE automation_outbox;
