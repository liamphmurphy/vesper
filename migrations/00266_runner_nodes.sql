-- +goose Up
-- Three-Plane Architecture compute runner enrollment tokens, enrolled runner
-- nodes, and sticky node affinity on runs.

CREATE TABLE runner_enrollment_tokens (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id       UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    created_by_user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    label              TEXT NOT NULL DEFAULT '',
    token_hash         BYTEA NOT NULL UNIQUE,
    expires_at         TIMESTAMPTZ NOT NULL,
    redeemed_at        TIMESTAMPTZ,
    redeemed_node_id   TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX runner_enrollment_tokens_workspace_created_idx
    ON runner_enrollment_tokens (workspace_id, created_at DESC);

CREATE TABLE runner_nodes (
    id                TEXT PRIMARY KEY,
    workspace_id      UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name              TEXT NOT NULL,
    hostname          TEXT NOT NULL DEFAULT '',
    os                TEXT NOT NULL,
    arch              TEXT NOT NULL,
    backends          TEXT[] NOT NULL DEFAULT '{}',
    capabilities      TEXT[] NOT NULL DEFAULT '{}',
    slot_limit        INT4 NOT NULL DEFAULT 1 CHECK (slot_limit >= 0),
    active_slots      INT4 NOT NULL DEFAULT 0 CHECK (active_slots >= 0),
    power_state       TEXT NOT NULL DEFAULT 'unknown' CHECK (power_state IN ('ac', 'battery', 'unknown')),
    ac_only           BOOLEAN NOT NULL DEFAULT false,
    state             TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'cordoned', 'draining')),
    tailscale_addrs   TEXT[] NOT NULL DEFAULT '{}',
    disk_stats        JSONB NOT NULL DEFAULT '{}'::jsonb,
    version           TEXT NOT NULL DEFAULT '',
    token_hash        BYTEA NOT NULL UNIQUE,
    enrolled_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_heartbeat_at TIMESTAMPTZ,
    revoked_at        TIMESTAMPTZ
);

CREATE INDEX runner_nodes_workspace_state_active_idx
    ON runner_nodes (workspace_id, state)
    WHERE revoked_at IS NULL;

-- Soft reference to runner_nodes(id) so draining or pruning ephemeral node rows
-- never cascade-deletes historical runs.
ALTER TABLE runs
    ADD COLUMN assigned_node_id TEXT;

CREATE INDEX runs_assigned_node_active_idx
    ON runs (assigned_node_id)
    WHERE state IN ('queued', 'starting', 'running', 'paused');

-- +goose Down
DROP INDEX IF EXISTS runs_assigned_node_active_idx;
ALTER TABLE runs DROP COLUMN IF EXISTS assigned_node_id;
DROP INDEX IF EXISTS runner_nodes_workspace_state_active_idx;
DROP TABLE IF EXISTS runner_nodes;
DROP INDEX IF EXISTS runner_enrollment_tokens_workspace_created_idx;
DROP TABLE IF EXISTS runner_enrollment_tokens;
