-- +goose Up
-- OpenClaw #6: Threshold-Driven Heartbeat Digest.
-- All tables live in public and are automatically included in vesper export/import.

CREATE TABLE IF NOT EXISTS heartbeat_configs (
    workspace_id        UUID PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    enabled             BOOLEAN NOT NULL DEFAULT TRUE,
    interval_minutes    INTEGER NOT NULL DEFAULT 60,
    urgency_threshold   INTEGER NOT NULL DEFAULT 60,
    include_needs_you   BOOLEAN NOT NULL DEFAULT TRUE,
    include_mail        BOOLEAN NOT NULL DEFAULT TRUE,
    include_pr_checks   BOOLEAN NOT NULL DEFAULT TRUE,
    include_fsrs        BOOLEAN NOT NULL DEFAULT TRUE,
    include_calendar    BOOLEAN NOT NULL DEFAULT TRUE,
    notify_bridge       BOOLEAN NOT NULL DEFAULT TRUE,
    quiet_hours_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    quiet_hours_start   TEXT NOT NULL DEFAULT '22:00',
    quiet_hours_end     TEXT NOT NULL DEFAULT '07:00',
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS heartbeat_digests (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id  UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    urgency_score INTEGER NOT NULL DEFAULT 0,
    threshold     INTEGER NOT NULL DEFAULT 60,
    interrupted   BOOLEAN NOT NULL DEFAULT FALSE,
    summary       TEXT NOT NULL DEFAULT '',
    signals_json  JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_heartbeat_digests_workspace_created
    ON heartbeat_digests (workspace_id, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS heartbeat_digests;
DROP TABLE IF EXISTS heartbeat_configs;
