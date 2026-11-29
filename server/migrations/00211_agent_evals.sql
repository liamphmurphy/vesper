-- +goose Up
-- Agent Eval, Replay & Harness Benchmark Lab: suites of reproducible prompt
-- test cases (authored or captured from chats), benchmark runs across
-- harnesses/models/efforts, and per-case scored results.
-- Durable user data: exported automatically by transfer.

CREATE TABLE eval_suites (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name         text NOT NULL,
  description  text NOT NULL DEFAULT '',
  cases_json   jsonb NOT NULL DEFAULT '[]'::jsonb,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE eval_runs (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  suite_id     uuid NOT NULL REFERENCES eval_suites(id) ON DELETE CASCADE,
  label        text NOT NULL DEFAULT '',
  harness      text NOT NULL,
  model        text NOT NULL DEFAULT '',
  effort       text NOT NULL DEFAULT '',
  persona_id   uuid,
  status       text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'completed', 'failed')),
  summary_json jsonb NOT NULL DEFAULT '{}'::jsonb,
  error_text   text NOT NULL DEFAULT '',
  started_at   timestamptz,
  completed_at timestamptz,
  created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE eval_case_results (
  id                     uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  run_id                 uuid NOT NULL REFERENCES eval_runs(id) ON DELETE CASCADE,
  case_id                text NOT NULL,
  case_name              text NOT NULL,
  output_text            text NOT NULL DEFAULT '',
  passed                 boolean NOT NULL DEFAULT false,
  score                  double precision NOT NULL DEFAULT 0,
  assertion_results_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  latency_ms             bigint NOT NULL DEFAULT 0,
  input_tokens           bigint NOT NULL DEFAULT 0,
  output_tokens          bigint NOT NULL DEFAULT 0,
  cache_read_tokens      bigint NOT NULL DEFAULT 0,
  est_cost_usd           double precision NOT NULL DEFAULT 0,
  error_text             text NOT NULL DEFAULT '',
  created_at             timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX eval_suites_workspace_user_updated_idx
  ON eval_suites (workspace_id, user_id, updated_at DESC);

CREATE INDEX eval_runs_suite_created_idx
  ON eval_runs (suite_id, created_at DESC);

CREATE INDEX eval_case_results_run_case_idx
  ON eval_case_results (run_id, case_id);

-- +goose Down
DROP TABLE IF EXISTS eval_case_results;
DROP TABLE IF EXISTS eval_runs;
DROP TABLE IF EXISTS eval_suites;
