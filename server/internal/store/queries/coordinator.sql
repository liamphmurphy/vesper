-- Space Coordinator queries: per-space coordinator settings, child-thread
-- lifecycle, spend/approval rollups, taint checks, and Space memory proposals.

-- name: LockChatSpace :one
SELECT * FROM chat_spaces
WHERE id = @id AND workspace_id = @workspace_id AND user_id = @user_id
FOR UPDATE;

-- name: GetSpaceByCoordinatorChatID :one
SELECT * FROM chat_spaces
WHERE coordinator_chat_id = @coordinator_chat_id;

-- name: SetChatSpaceCoordinator :one
UPDATE chat_spaces SET
  coordinator_chat_id = CASE WHEN @clear_coordinator::bool THEN NULL::uuid ELSE coalesce(sqlc.narg(coordinator_chat_id)::uuid, coordinator_chat_id) END,
  coordinator_default_tier = coalesce(sqlc.narg(coordinator_default_tier)::text, coordinator_default_tier),
  coordinator_thread_budget_tokens = CASE WHEN @clear_budget::bool THEN NULL::bigint ELSE coalesce(sqlc.narg(coordinator_thread_budget_tokens)::bigint, coordinator_thread_budget_tokens) END,
  coordinator_max_parallel = coalesce(sqlc.narg(coordinator_max_parallel)::int, coordinator_max_parallel),
  updated_at = now()
WHERE id = @id AND workspace_id = @workspace_id AND user_id = @user_id
RETURNING *;

-- name: SetChatSessionCoordinatorChild :one
UPDATE chat_sessions SET
  parent_coordinator_chat_id = @parent_coordinator_chat_id,
  coordinator_state = @coordinator_state,
  coordinator_brief = @coordinator_brief,
  coordinator_tier = @coordinator_tier,
  token_budget_cap = sqlc.narg(token_budget_cap),
  budget_paused_reason = NULL,
  updated_at = now()
WHERE id = @id
RETURNING *;

-- name: UpdateChatSessionCoordinatorState :one
UPDATE chat_sessions SET
  coordinator_state = @coordinator_state,
  coordinator_resolution_note = CASE
    WHEN @set_resolution_note::bool THEN sqlc.narg(coordinator_resolution_note)::text
    ELSE coordinator_resolution_note
  END,
  budget_paused_reason = CASE
    WHEN @clear_budget_reason::bool THEN NULL::text
    ELSE coalesce(sqlc.narg(budget_paused_reason)::text, budget_paused_reason)
  END,
  updated_at = now()
WHERE id = @id
RETURNING *;

-- name: UpdateChatSessionCoordinatorDigest :one
UPDATE chat_sessions SET
  coordinator_state = @coordinator_state,
  coordinator_digest = @coordinator_digest,
  budget_paused_reason = sqlc.narg(budget_paused_reason),
  updated_at = now()
WHERE id = @id
RETURNING *;

-- name: UpdateChatSessionBudgetCap :one
UPDATE chat_sessions SET
  token_budget_cap = CASE WHEN @clear_cap::bool THEN NULL::bigint ELSE coalesce(sqlc.narg(token_budget_cap)::bigint, token_budget_cap) END,
  coordinator_state = @coordinator_state,
  budget_paused_reason = NULL::text,
  updated_at = now()
WHERE id = @id
RETURNING *;

-- name: CountActiveSpaceCoordinatorThreads :one
SELECT count(*)::int FROM chat_sessions
WHERE parent_coordinator_chat_id = @coordinator_chat_id
  AND NOT archived
  AND coordinator_state IN ('working', 'waiting_on_you');

-- name: ChatTotalTokens :one
-- Cumulative input + output tokens across every run segment belonging to this chat.
SELECT coalesce(sum(r.input_tokens + r.output_tokens), 0)::bigint AS total_tokens
FROM runs r
WHERE r.id IN (
  SELECT c.current_run_id FROM chat_sessions c WHERE c.id = @chat_id AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.run_id FROM chat_messages m WHERE m.session_id = @chat_id AND m.run_id IS NOT NULL
);

-- name: ChatTokensByChatIDs :many
-- Cumulative input + output tokens per chat for a batch of chat IDs.
WITH chat_runs AS (
  SELECT c.id AS chat_id, c.current_run_id AS run_id
  FROM chat_sessions c
  WHERE c.id = ANY(@chat_ids::uuid[]) AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.session_id AS chat_id, m.run_id
  FROM chat_messages m
  WHERE m.session_id = ANY(@chat_ids::uuid[]) AND m.run_id IS NOT NULL
)
SELECT cr.chat_id, coalesce(sum(r.input_tokens + r.output_tokens), 0)::bigint AS total_tokens
FROM chat_runs cr
JOIN runs r ON r.id = cr.run_id
GROUP BY cr.chat_id;

-- name: CountPendingChatApprovals :one
SELECT (
  (SELECT count(*) FROM approval_requests ar WHERE ar.chat_id = @chat_id AND ar.state = 'pending') +
  (SELECT count(*) FROM push_requests pr WHERE pr.chat_id = @chat_id AND pr.state = 'pending') +
  (SELECT count(*) FROM connector_approvals ca WHERE ca.chat_id = @chat_id AND ca.state = 'pending') +
  (SELECT count(*) FROM user_secret_approvals sa WHERE sa.chat_id = @chat_id AND sa.state = 'pending') +
  (SELECT count(*) FROM vm_dependency_requests vd WHERE vd.chat_id = @chat_id AND vd.state = 'pending') +
  (SELECT count(*) FROM persona_proposals pp WHERE pp.chat_id = @chat_id AND pp.state = 'pending') +
  (SELECT count(*) FROM persona_character_proposals pcp WHERE pcp.chat_id = @chat_id AND pcp.state = 'pending') +
  (SELECT count(*) FROM pr_gate_proposals pgp WHERE pgp.chat_id = @chat_id AND pgp.state = 'pending') +
  (SELECT count(*) FROM ticket_change_requests tc WHERE tc.chat_id = @chat_id AND tc.state = 'pending')
)::int AS pending_count;

-- name: ListPendingChatApprovalSummaries :many
SELECT kind, id, summary, created_at FROM (
  SELECT 'approval'::text AS kind, ar.id::text AS id, ar.action_summary::text AS summary, ar.created_at
  FROM approval_requests ar WHERE ar.chat_id = @chat_id AND ar.state = 'pending'
  UNION ALL
  SELECT 'push_request'::text, pr.id::text, ('Push ' || pr.branch || ': ' || pr.title)::text, pr.created_at
  FROM push_requests pr WHERE pr.chat_id = @chat_id AND pr.state = 'pending'
  UNION ALL
  SELECT 'connector_approval'::text, ca.id::text, ('Use connector tool ' || ca.tool)::text, ca.created_at
  FROM connector_approvals ca WHERE ca.chat_id = @chat_id AND ca.state = 'pending'
  UNION ALL
  SELECT 'secret_approval'::text, sa.id::text, (sa.method || ' ' || sa.url)::text, sa.created_at
  FROM user_secret_approvals sa WHERE sa.chat_id = @chat_id AND sa.state = 'pending'
  UNION ALL
  SELECT 'vm_dep_approval'::text, vd.id::text,
    (CASE WHEN vd.kind = 'capability' THEN 'Enable ' || vd.capability ELSE 'Install Nix: ' || array_to_string(vd.packages, ', ') END)::text,
    vd.created_at
  FROM vm_dependency_requests vd WHERE vd.chat_id = @chat_id AND vd.state = 'pending'
  UNION ALL
  SELECT 'persona_proposal'::text, pp.id::text, ('Create persona ' || pp.name)::text, pp.created_at
  FROM persona_proposals pp WHERE pp.chat_id = @chat_id AND pp.state = 'pending'
  UNION ALL
  SELECT 'persona_character_proposal'::text, pcp.id::text, 'Update persona character'::text, pcp.created_at
  FROM persona_character_proposals pcp WHERE pcp.chat_id = @chat_id AND pcp.state = 'pending'
  UNION ALL
  SELECT 'pr_gate_proposal'::text, pgp.id::text, coalesce(nullif(pgp.summary, ''), 'Update PR gate settings')::text, pgp.created_at
  FROM pr_gate_proposals pgp WHERE pgp.chat_id = @chat_id AND pgp.state = 'pending'
  UNION ALL
  SELECT 'ticket_change'::text, tc.id::text, 'Ticket change request'::text, tc.created_at
  FROM ticket_change_requests tc WHERE tc.chat_id = @chat_id AND tc.state = 'pending'
) items
ORDER BY created_at DESC
LIMIT 20;

-- name: ChatTaintSources :many
-- Distinct untrusted external-data tools invoked across all runs of a chat,
-- including both direct tool_call events and tainted Code Mode script runs.
WITH chat_runs AS (
  SELECT c.current_run_id AS run_id FROM chat_sessions c WHERE c.id = @chat_id AND c.current_run_id IS NOT NULL
  UNION
  SELECT m.run_id FROM chat_messages m WHERE m.session_id = @chat_id AND m.run_id IS NOT NULL
),
direct_tools AS (
  SELECT DISTINCT (e.payload->>'tool')::text AS source
  FROM run_events e
  JOIN chat_runs cr ON cr.run_id = e.run_id
  WHERE e.type = 'tool_call'
    AND (
      (e.payload->>'tool') LIKE 'mail_%'
      OR (e.payload->>'tool') IN (
        'fetch_url', 'WebFetch', 'get_pr_diff', 'get_pr_review_guide', 'list_pr_checks', 'get_video_transcript',
        'read_library_item', 'list_saved_links', 'search_workspace', 'recall_context',
        'http_get_workspace', 'http_run_request', 'browser_snapshot', 'browser_observe'
      )
    )
),
script_taint AS (
  SELECT DISTINCT elem::text AS source
  FROM run_events e
  JOIN chat_runs cr ON cr.run_id = e.run_id
  CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(e.payload->'taint_sources', '[]'::jsonb)) AS elem
  WHERE e.type = 'script' AND e.payload->>'phase' = 'finished' AND (e.payload->>'tainted')::boolean = true
)
SELECT source FROM direct_tools
UNION
SELECT source FROM script_taint
ORDER BY source;

-- name: ListSpaceCoordinatorThreads :many
SELECT
  c.*,
  coalesce(p.name, '')::text AS persona_name,
  coalesce(p.color, '')::text AS persona_color,
  (
    (SELECT count(*) FROM approval_requests ar WHERE ar.chat_id = c.id AND ar.state = 'pending') +
    (SELECT count(*) FROM push_requests pr WHERE pr.chat_id = c.id AND pr.state = 'pending') +
    (SELECT count(*) FROM connector_approvals ca WHERE ca.chat_id = c.id AND ca.state = 'pending') +
    (SELECT count(*) FROM user_secret_approvals sa WHERE sa.chat_id = c.id AND sa.state = 'pending') +
    (SELECT count(*) FROM vm_dependency_requests vd WHERE vd.chat_id = c.id AND vd.state = 'pending') +
    (SELECT count(*) FROM persona_proposals pp WHERE pp.chat_id = c.id AND pp.state = 'pending') +
    (SELECT count(*) FROM persona_character_proposals pcp WHERE pcp.chat_id = c.id AND pcp.state = 'pending') +
    (SELECT count(*) FROM pr_gate_proposals pgp WHERE pgp.chat_id = c.id AND pgp.state = 'pending') +
    (SELECT count(*) FROM ticket_change_requests tc WHERE tc.chat_id = c.id AND tc.state = 'pending')
  )::int AS pending_approvals,
  coalesce((
    SELECT sum(r.input_tokens + r.output_tokens)
    FROM runs r
    WHERE r.id IN (
      SELECT c.current_run_id WHERE c.current_run_id IS NOT NULL
      UNION
      SELECT m.run_id FROM chat_messages m WHERE m.session_id = c.id AND m.run_id IS NOT NULL
    )
  ), 0)::bigint AS tokens_used,
  coalesce(pr.pr_url, '')::text AS latest_pr_url,
  coalesce(pr.pr_state, '')::text AS latest_pr_state,
  coalesce(pr.pr_number, 0)::int AS latest_pr_number,
  coalesce(pr.branch, '')::text AS latest_pr_branch
FROM chat_sessions c
LEFT JOIN personas p ON p.id = coalesce(c.speaker_persona_id, c.persona_id)
LEFT JOIN LATERAL (
  SELECT pr.pr_url, pr.pr_state, pr.pr_number, pr.branch
  FROM push_requests pr
  WHERE pr.chat_id = c.id
  ORDER BY pr.created_at DESC
  LIMIT 1
) pr ON true
WHERE c.parent_coordinator_chat_id = @coordinator_chat_id
  AND NOT c.archived
  AND (cardinality(@states::text[]) = 0 OR c.coordinator_state = ANY(@states::text[]))
ORDER BY
  CASE c.coordinator_state
    WHEN 'waiting_on_you' THEN 0
    WHEN 'paused_budget' THEN 1
    WHEN 'working' THEN 2
    WHEN 'ready_for_review' THEN 3
    WHEN 'resolved' THEN 4
    ELSE 5
  END,
  coalesce(c.last_message_at, c.updated_at) DESC,
  c.id DESC
LIMIT @row_limit::int;

-- name: CreateSpaceMemoryProposal :one
INSERT INTO space_memory_proposals (workspace_id, space_id, user_id, coordinator_chat_id, run_id, title, fact, why)
VALUES (@workspace_id, @space_id, @user_id, @coordinator_chat_id, sqlc.narg(run_id), @title, @fact, @why)
RETURNING *;

-- name: GetSpaceMemoryProposal :one
SELECT * FROM space_memory_proposals
WHERE id = @id AND space_id = @space_id AND workspace_id = @workspace_id AND user_id = @user_id;

-- name: LockSpaceMemoryProposal :one
SELECT * FROM space_memory_proposals
WHERE id = @id AND space_id = @space_id AND workspace_id = @workspace_id AND user_id = @user_id
FOR UPDATE;

-- name: ListSpaceMemoryProposals :many
SELECT * FROM space_memory_proposals
WHERE space_id = @space_id AND workspace_id = @workspace_id AND user_id = @user_id
  AND (sqlc.narg(state)::text IS NULL OR state = sqlc.narg(state))
ORDER BY created_at DESC, id DESC
LIMIT @row_limit::int;

-- name: DecideSpaceMemoryProposal :one
UPDATE space_memory_proposals SET
  state = @state,
  memory_id = sqlc.narg(memory_id),
  decided_at = now()
WHERE id = @id AND state = 'pending'
RETURNING *;
