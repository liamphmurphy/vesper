-- +goose Up
-- Space-level PR Quality Gates (floor policy shared across every persona in a
-- Space) and Space-targeted PR gate approval proposals.

ALTER TABLE chat_spaces
  ADD COLUMN pr_gates jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE pr_gate_proposals
  ADD COLUMN target_space_id uuid REFERENCES chat_spaces(id) ON DELETE CASCADE,
  ADD COLUMN proposed_space_pr_gates jsonb;

ALTER TABLE pr_gate_proposals
  DROP CONSTRAINT IF EXISTS pr_gate_proposals_check;

ALTER TABLE pr_gate_proposals
  ADD CONSTRAINT pr_gate_proposals_check CHECK (
    (target_persona_id IS NOT NULL AND proposed_pr_gates IS NOT NULL)
    OR (target_space_id IS NOT NULL AND proposed_space_pr_gates IS NOT NULL)
    OR (
      repository IS NOT NULL
      AND length(btrim(repository)) > 0
      AND (proposed_repo_cfg IS NOT NULL OR proposed_gate_storage IS NOT NULL)
    )
  );

-- +goose Down
ALTER TABLE pr_gate_proposals
  DROP CONSTRAINT IF EXISTS pr_gate_proposals_check;

DELETE FROM pr_gate_proposals
WHERE target_space_id IS NOT NULL
  AND target_persona_id IS NULL
  AND (repository IS NULL OR length(btrim(repository)) = 0 OR (proposed_repo_cfg IS NULL AND proposed_gate_storage IS NULL));

ALTER TABLE pr_gate_proposals
  ADD CONSTRAINT pr_gate_proposals_check CHECK (
    (target_persona_id IS NOT NULL AND proposed_pr_gates IS NOT NULL)
    OR (
      repository IS NOT NULL
      AND length(btrim(repository)) > 0
      AND (proposed_repo_cfg IS NOT NULL OR proposed_gate_storage IS NOT NULL)
    )
  );

ALTER TABLE pr_gate_proposals
  DROP COLUMN IF EXISTS proposed_space_pr_gates,
  DROP COLUMN IF EXISTS target_space_id;

ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS pr_gates;
