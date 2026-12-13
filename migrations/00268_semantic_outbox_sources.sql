-- +goose Up
-- Phase 4 of the unified search engine: the on-device semantic index shares
-- the search outbox instead of polling. The tables below are read only by the
-- semantic indexer (vesper_knowledge::semantic), so the keyword index skips
-- their kinds, but its drain still broadcasts them (vesper_search::Change,
-- vesper_search::SEMANTIC_ONLY_KINDS) and the semantic indexer re-embeds the
-- workspace they belong to. Updates queue only when a column the semantic
-- text, its visibility or its workspace depends on changes.
-- The trigger function is search_enqueue() from 00267_search_outbox.sql.

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON calendar_events
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('calendar');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON calendar_events
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.notes IS DISTINCT FROM NEW.notes OR OLD.location IS DISTINCT FROM NEW.location OR OLD.calendar_name IS DISTINCT FROM NEW.calendar_name OR OLD.attendees_json IS DISTINCT FROM NEW.attendees_json OR OLD.start_at IS DISTINCT FROM NEW.start_at OR OLD.end_at IS DISTINCT FROM NEW.end_at OR OLD.all_day IS DISTINCT FROM NEW.all_day OR OLD.status IS DISTINCT FROM NEW.status OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('calendar');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON reader_annotations
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('annotation');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON reader_annotations
    FOR EACH ROW WHEN (OLD.source_title IS DISTINCT FROM NEW.source_title OR OLD.quote IS DISTINCT FROM NEW.quote OR OLD.note IS DISTINCT FROM NEW.note OR OLD.locator IS DISTINCT FROM NEW.locator OR OLD.source_kind IS DISTINCT FROM NEW.source_kind OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('annotation');

CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON sheet_workbooks
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('sheet');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON sheet_workbooks
    FOR EACH ROW WHEN (OLD.title IS DISTINCT FROM NEW.title OR OLD.description IS DISTINCT FROM NEW.description OR OLD.sheets_json IS DISTINCT FROM NEW.sheets_json OR OLD.space_id IS DISTINCT FROM NEW.space_id OR OLD.user_id IS DISTINCT FROM NEW.user_id OR OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION search_enqueue('sheet');

-- The semantic "mail" source is the Mail Butler's triage log (mail_messages
-- is the keyword index's 'mail' kind), so it queues as 'mail_triage'.
CREATE TRIGGER search_outbox_ins_del AFTER INSERT OR DELETE ON mail_triage_log
    FOR EACH ROW EXECUTE FUNCTION search_enqueue('mail_triage');
CREATE TRIGGER search_outbox_upd AFTER UPDATE ON mail_triage_log
    FOR EACH ROW WHEN (OLD.subject IS DISTINCT FROM NEW.subject OR OLD.from_name IS DISTINCT FROM NEW.from_name OR OLD.from_email IS DISTINCT FROM NEW.from_email OR OLD.source_folder IS DISTINCT FROM NEW.source_folder OR OLD.target_folder IS DISTINCT FROM NEW.target_folder OR OLD.reason IS DISTINCT FROM NEW.reason OR OLD.account_id IS DISTINCT FROM NEW.account_id)
    EXECUTE FUNCTION search_enqueue('mail_triage');

-- +goose Down
DROP TRIGGER search_outbox_upd ON mail_triage_log;
DROP TRIGGER search_outbox_ins_del ON mail_triage_log;
DROP TRIGGER search_outbox_upd ON sheet_workbooks;
DROP TRIGGER search_outbox_ins_del ON sheet_workbooks;
DROP TRIGGER search_outbox_upd ON reader_annotations;
DROP TRIGGER search_outbox_ins_del ON reader_annotations;
DROP TRIGGER search_outbox_upd ON calendar_events;
DROP TRIGGER search_outbox_ins_del ON calendar_events;
DELETE FROM search_outbox WHERE kind IN ('calendar', 'annotation', 'sheet', 'mail_triage');
