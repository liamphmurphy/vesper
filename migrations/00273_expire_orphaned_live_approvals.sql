-- +goose Up
-- Live tool approval cards are held open by a harness hook's policy request,
-- which can't outlive the server. Cards left pending by hooks that gave up
-- early (a fixed 15 s timeout) or by a restart mid-wait can no longer be
-- acted on, and approving one later would pre-approve the same command if it
-- came up again. The server now expires them itself; this clears the ones
-- already stuck. Migrations run before the API serves, so no hook is waiting.
UPDATE approval_requests
   SET state = 'expired'
 WHERE state = 'pending'
   AND risk_summary = 'Harness tool requested this exact input';

-- +goose Down
-- Expired cards stay expired.
SELECT 1;
