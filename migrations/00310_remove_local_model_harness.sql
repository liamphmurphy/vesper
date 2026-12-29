-- +goose Up
-- Remove local/offline LLM harness support and local_only privacy locks.
UPDATE personas
SET default_harness = '', default_model = '', default_effort = ''
WHERE default_harness = 'local';

ALTER TABLE personas DROP CONSTRAINT IF EXISTS personas_default_harness_check;
ALTER TABLE personas ADD CONSTRAINT personas_default_harness_check
    CHECK (default_harness IN ('', 'claude-code', 'codex', 'antigravity'));

UPDATE chat_sessions
SET harness = '', model = '', effort = ''
WHERE harness = 'local';

ALTER TABLE chat_sessions DROP COLUMN IF EXISTS local_only;
ALTER TABLE personas DROP COLUMN IF EXISTS local_only;
ALTER TABLE chat_spaces DROP COLUMN IF EXISTS local_only;
ALTER TABLE semantic_source_settings DROP COLUMN IF EXISTS local_only;
ALTER TABLE skill_mining_jobs DROP COLUMN IF EXISTS local_only;

DROP TABLE IF EXISTS local_model_providers;

-- +goose Down
CREATE TABLE IF NOT EXISTS local_model_providers (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('ollama', 'mlx', 'openai_compat', 'apple_foundation')),
    base_url text NOT NULL,
    api_key_enc bytea,
    default_model text NOT NULL DEFAULT '',
    fast_model text NOT NULL DEFAULT '',
    deep_model text NOT NULL DEFAULT '',
    enabled boolean NOT NULL DEFAULT true,
    auto_fallback boolean NOT NULL DEFAULT false,
    background_tasks_local boolean NOT NULL DEFAULT false,
    discovered_models_json jsonb NOT NULL DEFAULT '[]'::jsonb,
    last_checked_at timestamptz,
    last_status text NOT NULL DEFAULT '',
    last_error text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS local_model_providers_workspace_idx
    ON local_model_providers (workspace_id, created_at);

ALTER TABLE skill_mining_jobs ADD COLUMN IF NOT EXISTS local_only boolean NOT NULL DEFAULT false;
ALTER TABLE semantic_source_settings ADD COLUMN IF NOT EXISTS local_only boolean NOT NULL DEFAULT false;
ALTER TABLE chat_spaces ADD COLUMN IF NOT EXISTS local_only boolean NOT NULL DEFAULT false;
ALTER TABLE personas ADD COLUMN IF NOT EXISTS local_only boolean NOT NULL DEFAULT false;
ALTER TABLE chat_sessions ADD COLUMN IF NOT EXISTS local_only boolean NOT NULL DEFAULT false;

ALTER TABLE personas DROP CONSTRAINT IF EXISTS personas_default_harness_check;
ALTER TABLE personas ADD CONSTRAINT personas_default_harness_check
    CHECK (default_harness IN ('', 'claude-code', 'codex', 'antigravity', 'local'));
