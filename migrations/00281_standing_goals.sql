-- +goose Up
-- Standing goals (Wisps phase 2). A goal run can now be `standing`: instead of
-- ending at done, each verifier pass ends in a verdict (quiet, notify,
-- needs_you, done, blocked) and a quiet or notify verdict parks the goal in
-- `waiting_wake` until one of its wake sources fires. See Knowledge:
-- Designs/Wisps: standing personal errands on Goal mode.
--
-- Wake sources get their own table rather than a target_goal_id on
-- workflow_triggers and scheduled_tasks: both of those are built around a
-- workflow or a prompt (workflow_id is NOT NULL and joined into every trigger
-- view), and a Wisp's wakes would otherwise show up as orphan rows in the
-- Workflows and Scheduled UIs. Trigger wake sources reuse the trigger kinds
-- and filters, schedule wake sources the scheduled-task schedule fields.

ALTER TABLE goal_runs
    ADD COLUMN surface            text NOT NULL DEFAULT 'chat' CHECK (surface IN ('chat', 'wisp')),
    ADD COLUMN lifetime           text NOT NULL DEFAULT 'bounded' CHECK (lifetime IN ('bounded', 'standing')),
    -- For a non-total period, max_spend_usd is the cap per period.
    ADD COLUMN budget_period      text NOT NULL DEFAULT 'total'
        CHECK (budget_period IN ('total', 'day', 'week', 'month')),
    ADD COLUMN period_spend_usd   double precision NOT NULL DEFAULT 0.0 CHECK (period_spend_usd >= 0),
    ADD COLUMN period_started_at  timestamptz NOT NULL DEFAULT now(),
    -- The "ping me when" text and any thresholds the drafter pulled out.
    ADD COLUMN notify_policy_json jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- Empty means the chat's own harness and model.
    ADD COLUMN worker_harness     text NOT NULL DEFAULT '',
    ADD COLUMN worker_model       text NOT NULL DEFAULT '',
    ADD COLUMN worker_speed       text NOT NULL DEFAULT 'standard' CHECK (worker_speed IN ('fast', 'standard')),
    -- Where the goal was created: chat, flyout, hotkey, imessage, mail...
    ADD COLUMN source             text NOT NULL DEFAULT 'chat',
    ADD COLUMN quiet_wakes        int NOT NULL DEFAULT 0 CHECK (quiet_wakes >= 0),
    ADD COLUMN last_wake_at       timestamptz;

ALTER TABLE goal_runs DROP CONSTRAINT goal_runs_status_check;
ALTER TABLE goal_runs ADD CONSTRAINT goal_runs_status_check
    CHECK (status IN (
        'draft',
        'running_worker',
        'verifying',
        'countdown_next',
        'waiting_wake',
        'paused_needs_you',
        'paused_user',
        'done',
        'stopped'
    ));
ALTER TABLE goal_runs ADD CONSTRAINT goal_runs_waiting_wake_standing_check
    CHECK (status <> 'waiting_wake' OR lifetime = 'standing');

DROP INDEX goal_runs_chat_active_idx;
CREATE INDEX goal_runs_chat_active_idx
    ON goal_runs (chat_id, status)
    WHERE status IN ('running_worker', 'verifying', 'countdown_next', 'waiting_wake', 'paused_needs_you', 'paused_user');

ALTER TABLE goal_iterations
    -- What started this wake: release, schedule, interval, trigger, manual, catch_up.
    ADD COLUMN wake_source      text NOT NULL DEFAULT '',
    -- The wake requests this wake is handling (one, or several queued ones).
    ADD COLUMN wake_events_json jsonb NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN verdict          text NOT NULL DEFAULT ''
        CHECK (verdict IN ('', 'quiet', 'notify', 'needs_you', 'done', 'blocked'));

CREATE TABLE goal_wake_sources (
    id            uuid PRIMARY KEY DEFAULT uuid_v7(),
    workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    goal_run_id   uuid NOT NULL REFERENCES goal_runs(id) ON DELETE CASCADE,
    kind          text NOT NULL CHECK (kind IN ('schedule', 'interval', 'trigger')),
    label         text NOT NULL DEFAULT '',
    -- schedule: the scheduled_tasks schedule fields.
    frequency     text NOT NULL DEFAULT '' CHECK (frequency IN ('', 'daily', 'weekly', 'monthly', 'cron')),
    weekdays      int[] NOT NULL DEFAULT '{}',
    month_day     int NOT NULL DEFAULT 1 CHECK (month_day BETWEEN 1 AND 31),
    at_time       text NOT NULL DEFAULT '09:00',
    timezone      text NOT NULL DEFAULT 'UTC',
    cron          text NOT NULL DEFAULT '',
    -- interval: seconds between wakes (at least five minutes).
    interval_sec  int NOT NULL DEFAULT 0,
    -- trigger: a workflow trigger kind and its filter.
    trigger_kind  text NOT NULL DEFAULT '' CHECK (trigger_kind IN (
        '', 'recording_finished', 'calendar_upcoming', 'calendar_ended',
        'mail_matched', 'pr_event', 'knowledge_updated'
    )),
    filter_json   jsonb NOT NULL DEFAULT '{}'::jsonb,
    enabled       boolean NOT NULL DEFAULT true,
    next_wake_at  timestamptz,
    last_fired_at timestamptz,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    CHECK (kind <> 'schedule' OR frequency <> ''),
    CHECK (kind <> 'interval' OR interval_sec >= 300),
    CHECK (kind <> 'trigger' OR trigger_kind <> '')
);

CREATE INDEX goal_wake_sources_goal_idx ON goal_wake_sources (goal_run_id);
CREATE INDEX goal_wake_sources_due_idx
    ON goal_wake_sources (next_wake_at)
    WHERE enabled AND kind IN ('schedule', 'interval');
CREATE INDEX goal_wake_sources_trigger_idx
    ON goal_wake_sources (workspace_id, trigger_kind)
    WHERE enabled AND kind = 'trigger';

-- Every wake request and what became of it: started a wake, queued (the goal
-- was busy or waiting on the person; queued requests start the next wake
-- together once it parks again), or skipped (asleep, finished, over budget).
-- A dedup key makes a redelivered event or a re-claimed schedule slot a no-op.
CREATE TABLE goal_wake_events (
    id             uuid PRIMARY KEY DEFAULT uuid_v7(),
    goal_run_id    uuid NOT NULL REFERENCES goal_runs(id) ON DELETE CASCADE,
    wake_source_id uuid REFERENCES goal_wake_sources(id) ON DELETE SET NULL,
    source_kind    text NOT NULL CHECK (source_kind IN ('release', 'schedule', 'interval', 'trigger', 'manual', 'catch_up')),
    dedup_key      text NOT NULL DEFAULT '',
    outcome        text NOT NULL CHECK (outcome IN ('started', 'queued', 'skipped')),
    detail         text NOT NULL DEFAULT '',
    summary        text NOT NULL DEFAULT '',
    payload_json   jsonb NOT NULL DEFAULT '{}'::jsonb,
    untrusted      boolean NOT NULL DEFAULT false,
    created_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX goal_wake_events_goal_idx ON goal_wake_events (goal_run_id, created_at DESC);
CREATE INDEX goal_wake_events_queued_idx ON goal_wake_events (goal_run_id) WHERE outcome = 'queued';
CREATE UNIQUE INDEX goal_wake_events_dedup_idx
    ON goal_wake_events (goal_run_id, dedup_key)
    WHERE dedup_key <> '';

-- +goose Down
DROP TABLE goal_wake_events;
DROP TABLE goal_wake_sources;
ALTER TABLE goal_iterations
    DROP COLUMN verdict,
    DROP COLUMN wake_events_json,
    DROP COLUMN wake_source;
UPDATE goal_runs SET status = 'paused_user' WHERE status = 'waiting_wake';
DROP INDEX goal_runs_chat_active_idx;
CREATE INDEX goal_runs_chat_active_idx
    ON goal_runs (chat_id, status)
    WHERE status IN ('running_worker', 'verifying', 'countdown_next', 'paused_needs_you', 'paused_user');
ALTER TABLE goal_runs DROP CONSTRAINT goal_runs_waiting_wake_standing_check;
ALTER TABLE goal_runs DROP CONSTRAINT goal_runs_status_check;
ALTER TABLE goal_runs ADD CONSTRAINT goal_runs_status_check
    CHECK (status IN (
        'draft',
        'running_worker',
        'verifying',
        'countdown_next',
        'paused_needs_you',
        'paused_user',
        'done',
        'stopped'
    ));
ALTER TABLE goal_runs
    DROP COLUMN last_wake_at,
    DROP COLUMN quiet_wakes,
    DROP COLUMN source,
    DROP COLUMN worker_speed,
    DROP COLUMN worker_model,
    DROP COLUMN worker_harness,
    DROP COLUMN notify_policy_json,
    DROP COLUMN period_started_at,
    DROP COLUMN period_spend_usd,
    DROP COLUMN budget_period,
    DROP COLUMN lifetime,
    DROP COLUMN surface;
