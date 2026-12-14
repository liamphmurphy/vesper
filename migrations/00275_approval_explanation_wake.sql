-- +goose Up
-- Stop the approval explainer from waking itself (see 00183 for the same bug
-- on vesper_work).
--
-- The explainer used to wake on every `approval.updated`, and each pass runs
-- UPDATEs on approval_requests. The statement-level realtime trigger fired for
-- those even when they matched 0 rows, so every pass sent `approval.updated`,
-- which woke the next pass: a tight loop for as long as the server ran. Each
-- hint also told every client that all chats, runs, the inbox and bootstrap
-- were stale, so the Mac app refetched the open chat dozens of times a second.
--
-- 1. The explainer wakes on its own `vesper_work` payload, sent only when a
--    card is queued for an explanation (claiming or finishing one doesn't).
-- 2. `approval.updated` fires per row, so a statement that changes nothing
--    sends nothing. pg_notify collapses identical payloads within a
--    transaction, so a multi-row update still sends one hint.
DROP TRIGGER IF EXISTS work_notify ON public.approval_requests;
CREATE TRIGGER work_notify AFTER INSERT OR UPDATE OF explanation_state ON public.approval_requests
  FOR EACH ROW WHEN (NEW.explanation_state = 'pending')
  EXECUTE FUNCTION public.notify_work('approval_explanation');

DROP TRIGGER IF EXISTS realtime_change ON public.approval_requests;
CREATE TRIGGER realtime_change AFTER INSERT OR DELETE OR UPDATE ON public.approval_requests
  FOR EACH ROW EXECUTE FUNCTION public.notify_change('approval.updated');

-- +goose Down
DROP TRIGGER IF EXISTS realtime_change ON public.approval_requests;
CREATE TRIGGER realtime_change AFTER INSERT OR DELETE OR UPDATE ON public.approval_requests
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_change('approval.updated');

DROP TRIGGER IF EXISTS work_notify ON public.approval_requests;
