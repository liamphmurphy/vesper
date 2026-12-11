-- +goose Up
-- Content-addressed local cache of passing hermetic PR quality gate check
-- verdicts, keyed by repository, check definition hash, local toolchain
-- hash, and git input tree hash so passing verdicts survive runner restarts
-- and reuse across turns, branches, and push staging.
CREATE TABLE pr_gate_results (
    repo_key text NOT NULL,
    check_hash text NOT NULL,
    toolchain_hash text NOT NULL,
    tree_hash text NOT NULL,
    check_id text NOT NULL DEFAULT '',
    outcome text NOT NULL CHECK (outcome IN ('pass')),
    summary text NOT NULL DEFAULT '',
    duration_ms bigint NOT NULL DEFAULT 0,
    runner_commit text NOT NULL DEFAULT '',
    finished_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_key, check_hash, toolchain_hash, tree_hash)
);

CREATE INDEX pr_gate_results_finished_at_idx
    ON pr_gate_results (finished_at DESC);

-- +goose Down
DROP INDEX IF EXISTS pr_gate_results_finished_at_idx;
DROP TABLE IF EXISTS pr_gate_results;
