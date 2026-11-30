-- +goose Up
-- Allow personas to default to the local/offline harness alongside cloud harnesses.
ALTER TABLE personas DROP CONSTRAINT IF EXISTS personas_default_harness_check;
ALTER TABLE personas ADD CONSTRAINT personas_default_harness_check
    CHECK (default_harness IN ('', 'claude-code', 'codex', 'antigravity', 'local'));

-- +goose Down
ALTER TABLE personas DROP CONSTRAINT IF EXISTS personas_default_harness_check;
ALTER TABLE personas ADD CONSTRAINT personas_default_harness_check
    CHECK (default_harness IN ('', 'claude-code', 'codex', 'antigravity'));
