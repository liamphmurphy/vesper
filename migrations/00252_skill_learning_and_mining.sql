-- +goose Up
-- Self-skill learning loop: persistent active skills across workspace/space/persona/project,
-- provenance & suppression on skill_proposals, and durable friction-based skill_mining_jobs queue.

CREATE TABLE IF NOT EXISTS active_skills (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id       UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    scope              TEXT NOT NULL CHECK (scope IN ('workspace', 'space', 'persona', 'project')),
    target_id          TEXT NOT NULL DEFAULT '',
    name               TEXT NOT NULL,
    description        TEXT NOT NULL,
    body               TEXT NOT NULL,
    enabled            BOOLEAN NOT NULL DEFAULT true,
    source_proposal_id UUID NULL REFERENCES skill_proposals(id) ON DELETE SET NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, scope, target_id, name)
);

CREATE INDEX IF NOT EXISTS idx_active_skills_ws_enabled
    ON active_skills (workspace_id, scope, target_id)
    WHERE enabled;

ALTER TABLE skill_proposals
    DROP CONSTRAINT IF EXISTS skill_proposals_kind_check,
    ADD CONSTRAINT skill_proposals_kind_check
        CHECK (kind IN ('propose', 'curator_cleanup', 'auto_mined')),
    DROP CONSTRAINT IF EXISTS skill_proposals_scope_check,
    ADD CONSTRAINT skill_proposals_scope_check
        CHECK (scope IN ('global', 'workspace', 'space', 'persona', 'project')),
    ADD COLUMN IF NOT EXISTS source_kind      TEXT NOT NULL DEFAULT 'agent',
    ADD COLUMN IF NOT EXISTS source_run_id    UUID NULL,
    ADD COLUMN IF NOT EXISTS source_turn_id   UUID NULL,
    ADD COLUMN IF NOT EXISTS source_event_id  TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS evidence_summary TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS fingerprint      TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS model_used       TEXT NOT NULL DEFAULT '',
    ADD COLUMN IF NOT EXISTS reject_reason    TEXT NOT NULL DEFAULT '';

CREATE UNIQUE INDEX IF NOT EXISTS idx_skill_proposals_source_event
    ON skill_proposals (workspace_id, source_kind, source_event_id)
    WHERE source_event_id <> '';

CREATE INDEX IF NOT EXISTS idx_skill_proposals_fingerprint
    ON skill_proposals (workspace_id, fingerprint, status)
    WHERE fingerprint <> '';

CREATE TABLE IF NOT EXISTS skill_mining_jobs (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    chat_id         UUID NULL,
    run_id          UUID NULL,
    turn_id         UUID NULL,
    persona_id      UUID NULL,
    space_id        UUID NULL,
    harness         TEXT NOT NULL DEFAULT '',
    model           TEXT NOT NULL DEFAULT '',
    local_only      BOOLEAN NOT NULL DEFAULT false,
    source_kind     TEXT NOT NULL CHECK (source_kind IN (
                        'turn_rollback', 'pr_gate_remediation',
                        'course_correction', 'ci_failure_resolved', 'manual'
                    )),
    source_event_id TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'queued'
                    CHECK (status IN ('queued', 'running', 'proposed', 'skipped', 'failed')),
    skip_reason     TEXT NOT NULL DEFAULT '',
    proposal_id     UUID NULL REFERENCES skill_proposals(id) ON DELETE SET NULL,
    payload         JSONB NOT NULL DEFAULT '{}'::jsonb,
    run_after       TIMESTAMPTZ NOT NULL DEFAULT now(),
    attempts        INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT NOT NULL DEFAULT '',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    started_at      TIMESTAMPTZ NULL,
    finished_at     TIMESTAMPTZ NULL,
    UNIQUE (workspace_id, source_kind, source_event_id)
);

CREATE INDEX IF NOT EXISTS idx_skill_mining_jobs_ready
    ON skill_mining_jobs (status, run_after)
    WHERE status = 'queued';

CREATE INDEX IF NOT EXISTS idx_skill_mining_jobs_chat
    ON skill_mining_jobs (workspace_id, chat_id, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS skill_mining_jobs;
DROP INDEX IF EXISTS idx_skill_proposals_fingerprint;
DROP INDEX IF EXISTS idx_skill_proposals_source_event;
ALTER TABLE skill_proposals
    DROP COLUMN IF EXISTS reject_reason,
    DROP COLUMN IF EXISTS model_used,
    DROP COLUMN IF EXISTS fingerprint,
    DROP COLUMN IF EXISTS evidence_summary,
    DROP COLUMN IF EXISTS source_event_id,
    DROP COLUMN IF EXISTS source_turn_id,
    DROP COLUMN IF EXISTS source_run_id,
    DROP COLUMN IF EXISTS source_kind;
DROP TABLE IF EXISTS active_skills;
