-- +goose Up
-- Cross-harness `auto` host approval mode: adds `auto` alongside `prompt` and
-- `yolo` on chat spaces, chat sessions, and execution proposals, and records
-- classifier escalation metadata on `approval_requests` when Stage 1/2 hands a
-- call to the person.

ALTER TABLE chat_spaces DROP CONSTRAINT IF EXISTS chat_spaces_host_approval_mode_check;
ALTER TABLE chat_spaces
  ADD CONSTRAINT chat_spaces_host_approval_mode_check
  CHECK (host_approval_mode IN ('prompt', 'auto', 'yolo'));

ALTER TABLE chat_sessions DROP CONSTRAINT IF EXISTS chat_sessions_host_approval_mode_check;
ALTER TABLE chat_sessions
  ADD CONSTRAINT chat_sessions_host_approval_mode_check
  CHECK (host_approval_mode IN ('prompt', 'auto', 'yolo'));

ALTER TABLE execution_backend_proposals
  DROP CONSTRAINT IF EXISTS execution_backend_proposals_approval_mode_check;
ALTER TABLE execution_backend_proposals
  ADD CONSTRAINT execution_backend_proposals_approval_mode_check
  CHECK (approval_mode IN ('prompt', 'auto', 'yolo'));

ALTER TABLE approval_requests
  ADD COLUMN classifier_verdict text NOT NULL DEFAULT '',
  ADD COLUMN classifier_reason text NOT NULL DEFAULT '',
  ADD COLUMN classifier_model text NOT NULL DEFAULT '';

-- +goose Down
ALTER TABLE approval_requests
  DROP COLUMN IF EXISTS classifier_model,
  DROP COLUMN IF EXISTS classifier_reason,
  DROP COLUMN IF EXISTS classifier_verdict;

UPDATE chat_spaces SET host_approval_mode = 'prompt' WHERE host_approval_mode = 'auto';
UPDATE chat_sessions SET host_approval_mode = 'prompt' WHERE host_approval_mode = 'auto';
UPDATE execution_backend_proposals SET approval_mode = 'prompt' WHERE approval_mode = 'auto';

ALTER TABLE chat_spaces DROP CONSTRAINT IF EXISTS chat_spaces_host_approval_mode_check;
ALTER TABLE chat_spaces
  ADD CONSTRAINT chat_spaces_host_approval_mode_check
  CHECK (host_approval_mode IN ('prompt', 'yolo'));

ALTER TABLE chat_sessions DROP CONSTRAINT IF EXISTS chat_sessions_host_approval_mode_check;
ALTER TABLE chat_sessions
  ADD CONSTRAINT chat_sessions_host_approval_mode_check
  CHECK (host_approval_mode IN ('prompt', 'yolo'));

ALTER TABLE execution_backend_proposals
  DROP CONSTRAINT IF EXISTS execution_backend_proposals_approval_mode_check;
ALTER TABLE execution_backend_proposals
  ADD CONSTRAINT execution_backend_proposals_approval_mode_check
  CHECK (approval_mode IN ('prompt', 'yolo'));
