-- +goose Up
-- A third chat execution backend: `contained` runs on the same enrolled host
-- runner node as `host`, with the machine's own toolchains, but inside a
-- kernel sandbox (file allowlist, egress only through a per-turn proxy).
-- A locked Space still defaults to microVM only (chat_spaces_host_locked_microvm).
-- See Knowledge: Architecture/Per-chat execution backends: opt-in host runner.

ALTER TABLE chat_spaces DROP CONSTRAINT IF EXISTS chat_spaces_default_backend_check;
ALTER TABLE chat_spaces
  ADD CONSTRAINT chat_spaces_default_backend_check
  CHECK (default_backend IN ('microvm', 'host', 'contained'));

ALTER TABLE chat_sessions DROP CONSTRAINT IF EXISTS chat_sessions_backend_override_check;
ALTER TABLE chat_sessions
  ADD CONSTRAINT chat_sessions_backend_override_check
  CHECK (backend_override IN ('microvm', 'host', 'contained'));

ALTER TABLE execution_backend_proposals
  DROP CONSTRAINT IF EXISTS execution_backend_proposals_backend_check;
ALTER TABLE execution_backend_proposals
  ADD CONSTRAINT execution_backend_proposals_backend_check
  CHECK (backend IN ('host', 'contained'));

-- +goose Down
-- Fall back to microVM (never widen a sandboxed choice to plain host).
UPDATE chat_spaces SET default_backend = 'microvm' WHERE default_backend = 'contained';
UPDATE chat_sessions SET backend_override = 'microvm' WHERE backend_override = 'contained';
DELETE FROM execution_backend_proposals WHERE backend = 'contained';

ALTER TABLE chat_spaces DROP CONSTRAINT IF EXISTS chat_spaces_default_backend_check;
ALTER TABLE chat_spaces
  ADD CONSTRAINT chat_spaces_default_backend_check
  CHECK (default_backend IN ('microvm', 'host'));

ALTER TABLE chat_sessions DROP CONSTRAINT IF EXISTS chat_sessions_backend_override_check;
ALTER TABLE chat_sessions
  ADD CONSTRAINT chat_sessions_backend_override_check
  CHECK (backend_override IN ('microvm', 'host'));

ALTER TABLE execution_backend_proposals
  DROP CONSTRAINT IF EXISTS execution_backend_proposals_backend_check;
ALTER TABLE execution_backend_proposals
  ADD CONSTRAINT execution_backend_proposals_backend_check
  CHECK (backend IN ('host'));
