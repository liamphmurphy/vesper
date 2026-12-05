-- +goose Up
-- Allow automatic bounded PR quality gate remediation follow-up turns when
-- staging catches a remediable gate failure on a chat push request.
ALTER TABLE run_turns DROP CONSTRAINT run_turns_trigger_check;
ALTER TABLE run_turns ADD CONSTRAINT run_turns_trigger_check
  CHECK (trigger IN ('start', 'approval', 'comment', 'resume', 'delegation', 'image_followup', 'pr_gate_remediation'));

-- +goose Down
UPDATE run_turns SET trigger = 'resume' WHERE trigger = 'pr_gate_remediation';
ALTER TABLE run_turns DROP CONSTRAINT run_turns_trigger_check;
ALTER TABLE run_turns ADD CONSTRAINT run_turns_trigger_check
  CHECK (trigger IN ('start', 'approval', 'comment', 'resume', 'delegation', 'image_followup'));
