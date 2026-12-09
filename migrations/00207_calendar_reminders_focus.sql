-- +goose Up
-- Apple Calendar, Reminders & Focus integration (EventKit bridge + CalDAV).

CREATE TABLE calendar_sources (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind text NOT NULL CHECK (kind IN ('eventkit', 'caldav')),
  name text NOT NULL,
  caldav_url text NOT NULL DEFAULT '',
  username text NOT NULL DEFAULT '',
  password_enc bytea,
  color text NOT NULL DEFAULT '#6366F1',
  enabled boolean NOT NULL DEFAULT true,
  last_synced_at timestamptz,
  last_error text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX calendar_sources_ws_user_idx
  ON calendar_sources (workspace_id, user_id);

CREATE TABLE calendar_events (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source_id uuid REFERENCES calendar_sources(id) ON DELETE CASCADE,
  external_id text NOT NULL DEFAULT '',
  calendar_name text NOT NULL DEFAULT 'Calendar',
  calendar_color text NOT NULL DEFAULT '#6366F1',
  title text NOT NULL,
  notes text NOT NULL DEFAULT '',
  location text NOT NULL DEFAULT '',
  url text NOT NULL DEFAULT '',
  start_at timestamptz NOT NULL,
  end_at timestamptz NOT NULL,
  all_day boolean NOT NULL DEFAULT false,
  timezone text NOT NULL DEFAULT 'UTC',
  status text NOT NULL DEFAULT 'confirmed' CHECK (status IN ('confirmed', 'tentative', 'cancelled')),
  attendees_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  recurrence_rule text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX calendar_events_external_uidx
  ON calendar_events (workspace_id, user_id, source_id, external_id)
  WHERE external_id <> '';

CREATE INDEX calendar_events_range_idx
  ON calendar_events (workspace_id, user_id, start_at, end_at);

CREATE TABLE reminders (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source_id uuid REFERENCES calendar_sources(id) ON DELETE CASCADE,
  external_id text NOT NULL DEFAULT '',
  list_name text NOT NULL DEFAULT 'Reminders',
  title text NOT NULL,
  notes text NOT NULL DEFAULT '',
  due_at timestamptz,
  priority int NOT NULL DEFAULT 0 CHECK (priority BETWEEN 0 AND 9),
  completed boolean NOT NULL DEFAULT false,
  completed_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX reminders_external_uidx
  ON reminders (workspace_id, user_id, source_id, external_id)
  WHERE external_id <> '';

CREATE INDEX reminders_status_due_idx
  ON reminders (workspace_id, user_id, completed, due_at);

CREATE TABLE calendar_proposals (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id uuid,
  persona_id uuid,
  kind text NOT NULL CHECK (kind IN ('create_event', 'update_event', 'delete_event', 'create_reminder', 'complete_reminder')),
  payload_json jsonb NOT NULL DEFAULT '{}'::jsonb,
  reason text NOT NULL DEFAULT '',
  status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
  applied_event_id uuid,
  applied_reminder_id uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  decided_at timestamptz
);

CREATE INDEX calendar_proposals_ws_user_status_idx
  ON calendar_proposals (workspace_id, user_id, status, created_at DESC);

CREATE TABLE focus_state (
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  mode text NOT NULL DEFAULT '',
  active boolean NOT NULL DEFAULT false,
  suppress_notifications boolean NOT NULL DEFAULT false,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, user_id)
);

-- +goose Down
DROP TABLE focus_state;
DROP TABLE calendar_proposals;
DROP TABLE reminders;
DROP TABLE calendar_events;
DROP TABLE calendar_sources;
