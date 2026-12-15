-- +goose Up
-- The PR sync poller (ported from Go's prsync) keeps push_requests.pr_state
-- and pr_feedback current. Its transitions become pr_event automations
-- through the automation outbox:
--
--   push_requests.pr_state -> merged | closed           detail 'merged' / 'closed'
--   pr_feedback: a new CI failure (ci_failed_at moves) detail 'ci_failed'
--   pr_feedback: CI turns passing                       detail 'ci_passed'
--   pr_feedback: a newer unresolved review comment      detail 'review_comment'
--
-- pr_feedback is keyed by (workspace_id, pr_url); it gains a uuid so the
-- outbox can carry it like every other source. The outbox gains `detail`,
-- the trigger's second argument, which tells the worker which transition
-- queued the row (approvals queue '' as before).
ALTER TABLE pr_feedback ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE pr_feedback ADD CONSTRAINT pr_feedback_id_key UNIQUE (id);

ALTER TABLE automation_outbox ADD COLUMN detail text NOT NULL DEFAULT '';

-- TG_ARGV[0] is the trigger kind; TG_ARGV[1], when given, the detail.
-- +goose StatementBegin
CREATE OR REPLACE FUNCTION automation_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO automation_outbox (kind, source_id, detail)
    VALUES (TG_ARGV[0], NEW.id, coalesce(TG_ARGV[1], ''));
    RETURN NULL;
END $$;
-- +goose StatementEnd

CREATE TRIGGER automation_outbox_merged AFTER UPDATE ON push_requests
    FOR EACH ROW
    WHEN (NEW.pr_state = 'merged' AND OLD.pr_state IS DISTINCT FROM 'merged')
    EXECUTE FUNCTION automation_enqueue('pr_event', 'merged');
CREATE TRIGGER automation_outbox_closed AFTER UPDATE ON push_requests
    FOR EACH ROW
    WHEN (NEW.pr_state = 'closed' AND OLD.pr_state IS DISTINCT FROM 'closed')
    EXECUTE FUNCTION automation_enqueue('pr_event', 'closed');

-- The poller keeps ci_failed_at while the same checks keep failing on the
-- same head, so it only moves for a new failure.
CREATE TRIGGER automation_outbox_ci_failed_ins AFTER INSERT ON pr_feedback
    FOR EACH ROW WHEN (NEW.ci_state = 'failing')
    EXECUTE FUNCTION automation_enqueue('pr_event', 'ci_failed');
CREATE TRIGGER automation_outbox_ci_failed_upd AFTER UPDATE ON pr_feedback
    FOR EACH ROW
    WHEN (NEW.ci_state = 'failing' AND NEW.ci_failed_at IS DISTINCT FROM OLD.ci_failed_at)
    EXECUTE FUNCTION automation_enqueue('pr_event', 'ci_failed');

-- Only a change to passing: a PR first seen already green is not news.
CREATE TRIGGER automation_outbox_ci_passed AFTER UPDATE ON pr_feedback
    FOR EACH ROW
    WHEN (NEW.ci_state = 'passing' AND OLD.ci_state <> 'passing')
    EXECUTE FUNCTION automation_enqueue('pr_event', 'ci_passed');

-- review_updated_at is the newest comment across unresolved threads, so a
-- new thread or reply moves it forward.
CREATE TRIGGER automation_outbox_review_ins AFTER INSERT ON pr_feedback
    FOR EACH ROW WHEN (NEW.unresolved_threads > 0 AND NEW.review_updated_at IS NOT NULL)
    EXECUTE FUNCTION automation_enqueue('pr_event', 'review_comment');
CREATE TRIGGER automation_outbox_review_upd AFTER UPDATE ON pr_feedback
    FOR EACH ROW
    WHEN (NEW.unresolved_threads > 0
          AND NEW.review_updated_at > coalesce(OLD.review_updated_at, '-infinity'::timestamptz))
    EXECUTE FUNCTION automation_enqueue('pr_event', 'review_comment');

-- +goose Down
DROP TRIGGER automation_outbox_review_upd ON pr_feedback;
DROP TRIGGER automation_outbox_review_ins ON pr_feedback;
DROP TRIGGER automation_outbox_ci_passed ON pr_feedback;
DROP TRIGGER automation_outbox_ci_failed_upd ON pr_feedback;
DROP TRIGGER automation_outbox_ci_failed_ins ON pr_feedback;
DROP TRIGGER automation_outbox_closed ON push_requests;
DROP TRIGGER automation_outbox_merged ON push_requests;
-- +goose StatementBegin
CREATE OR REPLACE FUNCTION automation_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO automation_outbox (kind, source_id) VALUES (TG_ARGV[0], NEW.id);
    RETURN NULL;
END $$;
-- +goose StatementEnd
ALTER TABLE automation_outbox DROP COLUMN detail;
ALTER TABLE pr_feedback DROP CONSTRAINT pr_feedback_id_key;
ALTER TABLE pr_feedback DROP COLUMN id;
