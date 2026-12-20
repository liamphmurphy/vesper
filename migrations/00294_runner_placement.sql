-- +goose Up
-- Only workspace owners write labels. Heartbeats replace telemetry independently.
ALTER TABLE runner_nodes ADD COLUMN labels text[] NOT NULL DEFAULT '{}';

CREATE TABLE runner_placement_defaults (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    workload text NOT NULL,
    placement jsonb NOT NULL,
    PRIMARY KEY (workspace_id, workload)
);

CREATE TABLE wisp_placements (
    goal_id uuid PRIMARY KEY REFERENCES goal_runs(id) ON DELETE CASCADE,
    placement jsonb NOT NULL
);

-- Host consent is local to this installation, separate from portable preferences.
CREATE TABLE wisp_host_grants (
    goal_id uuid PRIMARY KEY REFERENCES goal_runs(id) ON DELETE CASCADE
);

-- Turn lookup is on the scheduler's hot path, including for ordinary chats.
CREATE INDEX goal_worker_turn_idx ON goal_iterations(worker_turn_id) WHERE worker_turn_id IS NOT NULL;
CREATE INDEX goal_verifier_turn_idx ON goal_iterations(verifier_turn_id) WHERE verifier_turn_id IS NOT NULL;

-- +goose Down
DROP INDEX goal_worker_turn_idx, goal_verifier_turn_idx;
DROP TABLE wisp_host_grants, wisp_placements, runner_placement_defaults;
ALTER TABLE runner_nodes DROP COLUMN labels;
