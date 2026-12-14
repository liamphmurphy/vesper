-- +goose Up
-- Host approval cards explain what a command does. Vesper's own command
-- parser sets the risk flags when the card is created (never a model, so a
-- misleading explanation can't hide them); a fast model writes a short
-- plain-language explanation afterwards, which the card shows when ready.
--   none        no explanation for this card (not a shell command)
--   pending     waiting for the explainer
--   generating  claimed by the explainer (a local model call or a harness job)
--   ready       explanation and explanation_model are set
--   failed      the model call failed or timed out
--   unavailable no model may explain it (none configured, or Local Only
--               with no local model)
ALTER TABLE approval_requests
  ADD COLUMN risk_flags text[] NOT NULL DEFAULT '{}',
  ADD COLUMN explanation text NOT NULL DEFAULT '',
  ADD COLUMN explanation_model text NOT NULL DEFAULT '',
  ADD COLUMN explanation_state text NOT NULL DEFAULT 'none'
    CHECK (explanation_state IN ('none', 'pending', 'generating', 'ready', 'failed', 'unavailable')),
  ADD COLUMN explanation_claimed_at timestamptz;

CREATE INDEX approval_requests_explain_queue_idx
  ON approval_requests (created_at)
  WHERE explanation_state IN ('pending', 'generating');

-- +goose Down
DROP INDEX IF EXISTS approval_requests_explain_queue_idx;
ALTER TABLE approval_requests
  DROP COLUMN IF EXISTS explanation_claimed_at,
  DROP COLUMN IF EXISTS explanation_state,
  DROP COLUMN IF EXISTS explanation_model,
  DROP COLUMN IF EXISTS explanation,
  DROP COLUMN IF EXISTS risk_flags;
