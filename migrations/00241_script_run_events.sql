-- +goose Up
-- run_script reports the calls inside a script as "script" run events, since
-- the harness never sees them.
ALTER TABLE run_events DROP CONSTRAINT IF EXISTS run_events_type_check;
ALTER TABLE run_events ADD CONSTRAINT run_events_type_check
  CHECK (type = ANY (ARRAY['message', 'tool_call', 'tool_result', 'usage', 'error', 'lifecycle', 'script']));

-- +goose Down
DELETE FROM run_events WHERE type = 'script';
ALTER TABLE run_events DROP CONSTRAINT IF EXISTS run_events_type_check;
ALTER TABLE run_events ADD CONSTRAINT run_events_type_check
  CHECK (type = ANY (ARRAY['message', 'tool_call', 'tool_result', 'usage', 'error', 'lifecycle']));
