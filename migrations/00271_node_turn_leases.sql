-- +goose Up
-- Persisted Node Link turn leases. When a runner node accepts a turn lease the
-- control plane records which node holds it and the lease id it assigned, so a
-- node that reconnects (or a control plane that restarts) can re-adopt the
-- turn only when both match. A node's own claims are never trusted otherwise.
-- Both are cleared whenever the turn is requeued.
ALTER TABLE run_turns
    ADD COLUMN leased_node_id TEXT,
    ADD COLUMN node_lease_id TEXT;

CREATE INDEX run_turns_leased_node_running_idx
    ON run_turns (leased_node_id)
    WHERE leased_node_id IS NOT NULL AND status = 'running';

-- +goose Down
DROP INDEX IF EXISTS run_turns_leased_node_running_idx;
ALTER TABLE run_turns
    DROP COLUMN IF EXISTS node_lease_id,
    DROP COLUMN IF EXISTS leased_node_id;
