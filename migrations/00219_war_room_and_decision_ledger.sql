-- +goose Up
-- Multi-Persona Blind War Room & Calibrated Decision Ledger: parallel isolated blind
-- position papers, adversarial red-team cross-examination, structured synthesis, and
-- long-term calibrated outcome tracking linked to Knowledge and Reminders.

CREATE TABLE war_room_sessions (
  id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  space_id        uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  title           text NOT NULL,
  prompt          text NOT NULL,
  context_summary text NOT NULL DEFAULT '',
  linked_paths    text[] NOT NULL DEFAULT '{}'::text[],
  repo_url        text NOT NULL DEFAULT '',
  status          text NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'blind_running', 'red_team_running', 'synthesizing', 'ready', 'decided', 'failed')),
  persona_ids     uuid[] NOT NULL DEFAULT '{}'::uuid[],
  synthesis_json  jsonb NOT NULL DEFAULT '{}'::jsonb,
  error_message   text NOT NULL DEFAULT '',
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX war_room_sessions_ws_user_idx
  ON war_room_sessions (workspace_id, user_id, updated_at DESC);

CREATE TABLE war_room_entries (
  id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  session_id      uuid NOT NULL REFERENCES war_room_sessions(id) ON DELETE CASCADE,
  workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  persona_id      uuid REFERENCES personas(id) ON DELETE SET NULL,
  persona_name    text NOT NULL,
  persona_color   text NOT NULL DEFAULT '#6366f1',
  persona_role    text NOT NULL DEFAULT '',
  phase           text NOT NULL CHECK (phase IN ('blind', 'red_team')),
  target_entry_id uuid REFERENCES war_room_entries(id) ON DELETE SET NULL,
  target_persona  text NOT NULL DEFAULT '',
  stance          text NOT NULL DEFAULT '',
  confidence_pct  integer NOT NULL DEFAULT 70 CHECK (confidence_pct >= 0 AND confidence_pct <= 100),
  summary         text NOT NULL DEFAULT '',
  body_markdown   text NOT NULL DEFAULT '',
  assumptions     text[] NOT NULL DEFAULT '{}'::text[],
  risks           text[] NOT NULL DEFAULT '{}'::text[],
  model_used      text NOT NULL DEFAULT '',
  latency_ms      integer NOT NULL DEFAULT 0,
  created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX war_room_entries_session_phase_idx
  ON war_room_entries (session_id, phase, created_at ASC);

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

-- +goose Down
DROP TABLE IF EXISTS decision_ledger_entries;
DROP TABLE IF EXISTS war_room_entries;
DROP TABLE IF EXISTS war_room_sessions;
