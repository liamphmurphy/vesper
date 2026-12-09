-- +goose Up
-- Allow dismissing Mail Butler triage log entries from Mission Control without deleting audit history.

ALTER TABLE mail_triage_log
  ADD COLUMN IF NOT EXISTS dismissed_at timestamptz;

CREATE INDEX IF NOT EXISTS mail_triage_log_account_active_idx
  ON mail_triage_log (account_id, created_at DESC, id DESC)
  WHERE dismissed_at IS NULL;

DROP TRIGGER IF EXISTS realtime_change ON mail_triage_log;
CREATE TRIGGER realtime_change
  AFTER INSERT OR DELETE OR UPDATE ON mail_triage_log
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_change('mail.updated');

-- +goose Down
DROP TRIGGER IF EXISTS realtime_change ON mail_triage_log;
DROP INDEX IF EXISTS mail_triage_log_account_active_idx;
ALTER TABLE mail_triage_log DROP COLUMN IF EXISTS dismissed_at;
