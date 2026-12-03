-- +goose Up
-- Workstream 2A: Proposal-gated SKILL.md extraction and proposal-only Skill Curator.

CREATE TABLE IF NOT EXISTS skill_proposals (
    id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id         UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    chat_id              UUID NULL,
    kind                 TEXT NOT NULL DEFAULT 'propose' CHECK (kind IN ('propose', 'curator_cleanup')),
    scope                TEXT NOT NULL CHECK (scope IN ('global', 'project')),
    target_id            TEXT NOT NULL,
    project_key          TEXT NOT NULL DEFAULT '',
    name                 TEXT NOT NULL,
    description          TEXT NOT NULL,
    body                 TEXT NOT NULL,
    rationale            TEXT NOT NULL DEFAULT '',
    replaces_skill       TEXT NOT NULL DEFAULT '',
    guard_status         TEXT NOT NULL DEFAULT 'clean' CHECK (guard_status IN ('clean', 'flagged')),
    guard_findings       TEXT[] NOT NULL DEFAULT '{}',
    resolved_skill_count INTEGER NOT NULL DEFAULT 0,
    max_skills           INTEGER NOT NULL DEFAULT 30,
    status               TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
    resolved_at          TIMESTAMPTZ NULL
);

CREATE INDEX IF NOT EXISTS idx_skill_proposals_ws_status
    ON skill_proposals (workspace_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS skill_usage_telemetry (
    workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    scope        TEXT NOT NULL,
    target_id    TEXT NOT NULL,
    skill_name   TEXT NOT NULL,
    invocations  INTEGER NOT NULL DEFAULT 0,
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (workspace_id, scope, target_id, skill_name)
);

-- +goose Down
DROP TABLE IF EXISTS skill_usage_telemetry;
DROP TABLE IF EXISTS skill_proposals;
