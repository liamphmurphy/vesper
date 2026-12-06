-- +goose Up
-- Two-way Apple Calendar & Reminders sync: Vesper-side changes wait here until
-- the Mac app's EventKit bridge applies them and acknowledges. The payload is
-- read from the live row at delivery, so an outbox row only names the item;
-- deletes keep the Apple identifier because their row is gone.

CREATE TABLE calendar_writebacks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  item_kind text NOT NULL CHECK (item_kind IN ('event', 'reminder')),
  op text NOT NULL CHECK (op IN ('create', 'update', 'delete')),
  -- calendar_events.id or reminders.id; no foreign key, since a delete
  -- outlives its row.
  item_id uuid NOT NULL,
  external_id text NOT NULL DEFAULT '',
  -- When Vesper last changed the item, compared with Apple's last-modified
  -- date to decide which side wins a conflict.
  queued_at timestamptz NOT NULL DEFAULT now(),
  attempts int NOT NULL DEFAULT 0,
  last_error text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now()
);

-- One pending create or update per item: a later change rides on it.
CREATE UNIQUE INDEX calendar_writebacks_item_uidx
  ON calendar_writebacks (item_kind, item_id)
  WHERE op <> 'delete';

CREATE INDEX calendar_writebacks_user_idx
  ON calendar_writebacks (workspace_id, user_id, created_at);

-- Tell the Mac app there is something to write to Apple.
CREATE TRIGGER realtime_change
  AFTER INSERT ON calendar_writebacks
  FOR EACH STATEMENT EXECUTE FUNCTION public.notify_change('calendar.updated');

-- +goose Down
DROP TABLE IF EXISTS calendar_writebacks;
