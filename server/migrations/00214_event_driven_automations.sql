-- +goose Up
-- Event-driven cross-app automations, branch/action workflow execution state,
-- causation loop guards, and deduplicated trigger firing log.

ALTER TABLE workflow_steps
  DROP CONSTRAINT IF EXISTS workflow_steps_state_check;

ALTER TABLE workflow_steps
  ADD CONSTRAINT workflow_steps_state_check
  CHECK (state IN ('running', 'waiting', 'done', 'failed', 'stale', 'skipped'));

CREATE TABLE workflow_triggers (
  id                  uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id        uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id             uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  workflow_id         uuid NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
  space_id            uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  name                text NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 120),
  kind                text NOT NULL CHECK (kind IN (
    'recording_finished',
    'calendar_upcoming',
    'calendar_ended',
    'mail_matched',
    'pr_event',
    'knowledge_updated',
    'webhook'
  )),
  filter_json         jsonb NOT NULL DEFAULT '{}'::jsonb,
  enabled             boolean NOT NULL DEFAULT true,
  cooldown_seconds    integer NOT NULL DEFAULT 60 CHECK (cooldown_seconds BETWEEN 0 AND 86400),
  max_runs_per_hour   integer NOT NULL DEFAULT 20 CHECK (max_runs_per_hour BETWEEN 1 AND 500),
  webhook_secret_hash text NOT NULL DEFAULT '',
  last_fired_at       timestamptz,
  run_count           integer NOT NULL DEFAULT 0 CHECK (run_count >= 0),
  last_error          text NOT NULL DEFAULT '',
  created_at          timestamptz NOT NULL DEFAULT now(),
  updated_at          timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX workflow_triggers_ws_kind_enabled_idx
  ON workflow_triggers (workspace_id, kind, enabled);

CREATE INDEX workflow_triggers_owner_idx
  ON workflow_triggers (workspace_id, user_id, created_at DESC);

ALTER TABLE workflow_runs
  ADD COLUMN IF NOT EXISTS trigger_id uuid REFERENCES workflow_triggers(id) ON DELETE SET NULL,
  ADD COLUMN IF NOT EXISTS origin_workflow_run_id uuid REFERENCES workflow_runs(id) ON DELETE SET NULL,
  ADD COLUMN IF NOT EXISTS causation_depth integer NOT NULL DEFAULT 0 CHECK (causation_depth >= 0),
  ADD COLUMN IF NOT EXISTS untrusted_input boolean NOT NULL DEFAULT false;

CREATE TABLE automation_events (
  id              uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  trigger_id      uuid NOT NULL REFERENCES workflow_triggers(id) ON DELETE CASCADE,
  workflow_run_id uuid REFERENCES workflow_runs(id) ON DELETE SET NULL,
  event_kind      text NOT NULL,
  dedup_key       text NOT NULL DEFAULT '',
  causation_depth integer NOT NULL DEFAULT 0 CHECK (causation_depth >= 0),
  origin_run_id   uuid,
  status          text NOT NULL CHECK (status IN ('fired', 'deduped', 'rate_limited', 'loop_blocked', 'filtered', 'error', 'dry_run')),
  detail          text NOT NULL DEFAULT '',
  payload_json    jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX automation_events_dedup_fired_uidx
  ON automation_events (trigger_id, dedup_key)
  WHERE status = 'fired' AND dedup_key <> '';

CREATE INDEX automation_events_trigger_created_idx
  ON automation_events (trigger_id, created_at DESC);

CREATE INDEX automation_events_owner_created_idx
  ON automation_events (workspace_id, user_id, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS automation_events;

ALTER TABLE workflow_runs
  DROP COLUMN IF EXISTS untrusted_input,
  DROP COLUMN IF EXISTS causation_depth,
  DROP COLUMN IF EXISTS origin_workflow_run_id,
  DROP COLUMN IF EXISTS trigger_id;

DROP TABLE IF EXISTS workflow_triggers;

UPDATE workflow_steps SET state = 'stale' WHERE state = 'skipped';

ALTER TABLE workflow_steps
  DROP CONSTRAINT IF EXISTS workflow_steps_state_check;

ALTER TABLE workflow_steps
  ADD CONSTRAINT workflow_steps_state_check
  CHECK (state IN ('running', 'waiting', 'done', 'failed', 'stale'));
