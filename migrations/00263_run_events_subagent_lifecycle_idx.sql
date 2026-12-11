-- +goose Up
-- Run event lists keep subagent lifecycle events past their 1000-event cap so
-- early subagent waves keep their lanes; this keeps that lookup off a scan of
-- the whole run on every live refetch.
CREATE INDEX IF NOT EXISTS run_events_subagent_lifecycle_idx
    ON run_events (run_id, seq)
    WHERE type = 'lifecycle' AND payload ? 'subagent_id';

-- +goose Down
DROP INDEX IF EXISTS run_events_subagent_lifecycle_idx;
