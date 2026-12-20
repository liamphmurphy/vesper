-- +goose Up
-- Turn timing metrics queries (GET /api/v1/metrics/turn-timings and the
-- list_turn_timings MCP tool) read only lifecycle/turn_timing rows ordered
-- newest-first; keep that off a full scan of run_events.
CREATE INDEX IF NOT EXISTS run_events_turn_timing_at_idx
    ON public.run_events (at DESC, run_id)
    WHERE type = 'lifecycle' AND payload->>'state' = 'turn_timing';

-- +goose Down
DROP INDEX IF EXISTS run_events_turn_timing_at_idx;
