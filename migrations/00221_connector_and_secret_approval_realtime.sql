-- +goose Up
-- Emit realtime change hints for connector and API secret approvals, proposals,
-- and configuration tables so SSE clients (including the native Mac app's
-- QueryStore and InboxMonitor) surface pending approval cards and inbox items
-- immediately instead of waiting on fallback polls.
CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.connector_approvals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.connector_approvals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.connector_approvals
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.connector_proposals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.connector_proposals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.connector_proposals
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.user_secret_approvals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.user_secret_approvals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.user_secret_approvals
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.user_secret_proposals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.user_secret_proposals
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.user_secret_proposals
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('approval.updated', 'id');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.connectors
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('connector.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.connectors
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('connector.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.connectors
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('connector.updated', 'id');

CREATE TRIGGER realtime_change_ins
  AFTER INSERT ON public.user_secrets
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('api_secret.updated', 'id');
CREATE TRIGGER realtime_change_upd
  AFTER UPDATE ON public.user_secrets
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('api_secret.updated', 'id');
CREATE TRIGGER realtime_change_del
  AFTER DELETE ON public.user_secrets
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_entity_change('api_secret.updated', 'id');

-- +goose Down
DROP TRIGGER IF EXISTS realtime_change_del ON public.user_secrets;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.user_secrets;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.user_secrets;

DROP TRIGGER IF EXISTS realtime_change_del ON public.connectors;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.connectors;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.connectors;

DROP TRIGGER IF EXISTS realtime_change_del ON public.user_secret_proposals;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.user_secret_proposals;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.user_secret_proposals;

DROP TRIGGER IF EXISTS realtime_change_del ON public.user_secret_approvals;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.user_secret_approvals;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.user_secret_approvals;

DROP TRIGGER IF EXISTS realtime_change_del ON public.connector_proposals;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.connector_proposals;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.connector_proposals;

DROP TRIGGER IF EXISTS realtime_change_del ON public.connector_approvals;
DROP TRIGGER IF EXISTS realtime_change_upd ON public.connector_approvals;
DROP TRIGGER IF EXISTS realtime_change_ins ON public.connector_approvals;
