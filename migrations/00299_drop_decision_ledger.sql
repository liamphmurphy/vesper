-- +goose Up
-- Remove the Decision Ledger: it saw almost no use and recorded no outcomes.
-- Knowledge Decisions/ pages are the decision log. War Room sessions stay;
-- they no longer link to ledger entries. Reminders a ledger entry created are
-- left alone.
DROP TABLE IF EXISTS decision_ledger_entries;

-- +goose Down
CREATE TABLE decision_ledger_entries (
  id                    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id          uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id               uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  war_room_session_id   uuid REFERENCES war_room_sessions(id) ON DELETE SET NULL,
  space_id              uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  title                 text NOT NULL,
  decision_summary      text NOT NULL,
  chosen_option         text NOT NULL DEFAULT '',
  alternatives_json     jsonb NOT NULL DEFAULT '[]'::jsonb,
  confidence_pct        integer NOT NULL CHECK (confidence_pct >= 1 AND confidence_pct <= 99),
  kill_criteria         text NOT NULL DEFAULT '',
  dissent_summary       text NOT NULL DEFAULT '',
  knowledge_artifact_id uuid REFERENCES artifacts(id) ON DELETE SET NULL,
  knowledge_path        text NOT NULL DEFAULT '',
  reminder_id           uuid REFERENCES reminders(id) ON DELETE SET NULL,
  review_interval_days  integer NOT NULL DEFAULT 90 CHECK (review_interval_days >= 1 AND review_interval_days <= 3650),
  review_due_at         timestamptz NOT NULL,
  status                text NOT NULL DEFAULT 'open'
                          CHECK (status IN ('open', 'due', 'reviewed', 'superseded')),
  outcome               text NOT NULL DEFAULT ''
                          CHECK (outcome IN ('', 'succeeded', 'mixed', 'failed')),
  outcome_score         double precision,
  outcome_notes         text NOT NULL DEFAULT '',
  prescient_persona_ids uuid[] NOT NULL DEFAULT '{}'::uuid[],
  reviewed_at           timestamptz,
  created_at            timestamptz NOT NULL DEFAULT now(),
  updated_at            timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX decision_ledger_ws_user_due_idx
  ON decision_ledger_entries (workspace_id, user_id, status, review_due_at ASC);
