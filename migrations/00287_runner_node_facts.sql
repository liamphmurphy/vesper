-- +goose Up
-- Runner node resource telemetry (CPU cores, memory, load) and explicit
-- sandbox strength (`vm`, `bwrap`, `seatbelt`, `none`, `unknown`) so the
-- scheduler, API, MCP `list_runners`, and clients can distinguish isolation
-- backends without guessing from capability strings.

ALTER TABLE runner_nodes
    ADD COLUMN sandbox_kind text NOT NULL DEFAULT 'unknown',
    ADD COLUMN resource_stats jsonb NOT NULL DEFAULT '{}'::jsonb;

-- +goose Down
ALTER TABLE runner_nodes
    DROP COLUMN resource_stats,
    DROP COLUMN sandbox_kind;
