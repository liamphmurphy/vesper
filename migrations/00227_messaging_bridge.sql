-- +goose Up
-- Workstream 1: Allowlisted Messaging Bridge (iMessage / Signal -> Spaces & Needs You).
-- All tables live in public and are automatically included in vesper export/import.

CREATE TABLE IF NOT EXISTS messaging_bridge_configs (
    workspace_id        UUID PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    enabled             BOOLEAN NOT NULL DEFAULT FALSE,
    transport           TEXT NOT NULL DEFAULT 'imessage',
    allowlisted_senders TEXT[] NOT NULL DEFAULT '{}',
    default_space_id    UUID NULL,
    quiet_hours_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    quiet_hours_start   TEXT NOT NULL DEFAULT '22:00',
    quiet_hours_end     TEXT NOT NULL DEFAULT '07:00',
    coalesce_window_sec INTEGER NOT NULL DEFAULT 45,
    high_risk_confirm   BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS messaging_bridge_triage_codes (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    code            TEXT NOT NULL,
    item_kind       TEXT NOT NULL,
    item_id         TEXT NOT NULL,
    title           TEXT NOT NULL,
    high_risk       BOOLEAN NOT NULL DEFAULT FALSE,
    pending_confirm BOOLEAN NOT NULL DEFAULT FALSE,
    snoozed_until   TIMESTAMPTZ NULL,
    resolved_at     TIMESTAMPTZ NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, code)
);

CREATE INDEX IF NOT EXISTS idx_msgbridge_triage_open
    ON messaging_bridge_triage_codes (workspace_id, created_at DESC)
    WHERE resolved_at IS NULL;

CREATE TABLE IF NOT EXISTS messaging_bridge_messages (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    direction    TEXT NOT NULL CHECK (direction IN ('outbound', 'inbound')),
    transport    TEXT NOT NULL,
    sender       TEXT NOT NULL,
    body         TEXT NOT NULL,
    external_id  TEXT NOT NULL DEFAULT '',
    status       TEXT NOT NULL DEFAULT 'sent',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_msgbridge_messages_ws_created
    ON messaging_bridge_messages (workspace_id, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS messaging_bridge_messages;
DROP TABLE IF EXISTS messaging_bridge_triage_codes;
DROP TABLE IF EXISTS messaging_bridge_configs;
