-- +goose Up
-- Archive all leftover Work-mode main agents, revoke their tokens, and drop
-- their legacy project overrides. The built-in assistant row (kind = 'assistant')
-- remains until live chat/run auth is decoupled from the agents table.

UPDATE agent_tokens
   SET revoked_at = now()
 WHERE revoked_at IS NULL
   AND agent_id IN (SELECT id FROM agents WHERE kind = 'main');

DELETE FROM agent_project_overrides;

UPDATE agents
   SET archived_at = now()
 WHERE kind = 'main'
   AND archived_at IS NULL;

-- +goose Down
-- Archiving legacy Work-mode agents is intentionally irreversible.
SELECT 1;
