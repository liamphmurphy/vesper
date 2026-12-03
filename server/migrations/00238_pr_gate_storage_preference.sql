-- +goose Up
-- Remember per-repository PR gate storage preference ('unset', 'repo', or
-- 'internal') so personas ask once before creating .vesper/gates.yaml and
-- never clutter repos where the person chose internal Vesper storage.

ALTER TABLE repository_push_policies
  ADD COLUMN gate_storage text NOT NULL DEFAULT 'unset'
    CHECK (gate_storage IN ('unset', 'repo', 'internal'));

ALTER TABLE pr_gate_proposals
  ADD COLUMN proposed_gate_storage text
    CHECK (proposed_gate_storage IS NULL OR proposed_gate_storage IN ('unset', 'repo', 'internal'));

ALTER TABLE pr_gate_proposals
  DROP CONSTRAINT IF EXISTS pr_gate_proposals_check;

ALTER TABLE pr_gate_proposals
  ADD CONSTRAINT pr_gate_proposals_check CHECK (
    (target_persona_id IS NOT NULL AND proposed_pr_gates IS NOT NULL)
    OR (
      repository IS NOT NULL
      AND length(btrim(repository)) > 0
      AND (proposed_repo_cfg IS NOT NULL OR proposed_gate_storage IS NOT NULL)
    )
  );

-- +goose Down
ALTER TABLE pr_gate_proposals
  DROP CONSTRAINT IF EXISTS pr_gate_proposals_check;
ALTER TABLE pr_gate_proposals
  ADD CONSTRAINT pr_gate_proposals_check CHECK (
    (target_persona_id IS NOT NULL AND proposed_pr_gates IS NOT NULL)
    OR (repository IS NOT NULL AND length(btrim(repository)) > 0 AND proposed_repo_cfg IS NOT NULL)
  );
ALTER TABLE pr_gate_proposals DROP COLUMN IF EXISTS proposed_gate_storage;
ALTER TABLE repository_push_policies DROP COLUMN IF EXISTS gate_storage;
