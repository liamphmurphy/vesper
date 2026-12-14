-- +goose Up
-- Goal mode: bounded, verifier-driven persistent runs on the Node Link turn spine.
-- See Knowledge: Architecture/Goal mode: persistent runs with agent verifier.

CREATE TABLE goal_runs (
    id                            uuid PRIMARY KEY DEFAULT uuid_v7(),
    workspace_id                  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    chat_id                       uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    status                        text NOT NULL DEFAULT 'running_worker'
        CHECK (status IN (
            'draft',
            'running_worker',
            'verifying',
            'countdown_next',
            'paused_needs_you',
            'paused_user',
            'done',
            'stopped'
        )),
    title                         text NOT NULL,
    original_prompt               text NOT NULL,
    worker_persona_id             uuid REFERENCES personas(id) ON DELETE SET NULL,
    verifier_persona_id           uuid REFERENCES personas(id) ON DELETE SET NULL,
    verifier_harness              text NOT NULL,
    verifier_model                text NOT NULL DEFAULT '',
    verifier_effort               text NOT NULL DEFAULT 'high',
    criteria_json                 jsonb NOT NULL DEFAULT '[]'::jsonb,
    protected_paths               text[] NOT NULL DEFAULT ARRAY['tests/**', '.vesper/gates.yaml'],
    approved_protected_exceptions text[] NOT NULL DEFAULT '{}',
    max_iterations                int NOT NULL DEFAULT 12 CHECK (max_iterations BETWEEN 1 AND 100),
    max_tokens                    bigint NOT NULL DEFAULT 4000000 CHECK (max_tokens > 0),
    max_spend_usd                 double precision NOT NULL DEFAULT 25.0 CHECK (max_spend_usd >= 0),
    max_wall_clock_sec            int NOT NULL DEFAULT 21600 CHECK (max_wall_clock_sec > 0),
    stall_threshold               int NOT NULL DEFAULT 2 CHECK (stall_threshold BETWEEN 1 AND 20),
    auto_continue_sec             int NOT NULL DEFAULT 30 CHECK (auto_continue_sec BETWEEN 0 AND 3600),
    current_iteration             int NOT NULL DEFAULT 0,
    consecutive_no_progress       int NOT NULL DEFAULT 0,
    last_brief_hash               text NOT NULL DEFAULT '',
    start_commit_sha              text NOT NULL DEFAULT '',
    tokens_used_worker            bigint NOT NULL DEFAULT 0,
    tokens_used_verifier          bigint NOT NULL DEFAULT 0,
    spend_usd_worker              double precision NOT NULL DEFAULT 0.0,
    spend_usd_verifier            double precision NOT NULL DEFAULT 0.0,
    elapsed_wall_sec              int NOT NULL DEFAULT 0,
    pause_reason                  text NOT NULL DEFAULT '',
    pause_summary                 text NOT NULL DEFAULT '',
    pause_options_json            jsonb NOT NULL DEFAULT '[]'::jsonb,
    pending_steer_note            text NOT NULL DEFAULT '',
    countdown_until               timestamptz,
    verifier_retry_count          int NOT NULL DEFAULT 0,
    started_at                    timestamptz,
    completed_at                  timestamptz,
    created_at                    timestamptz NOT NULL DEFAULT now(),
    updated_at                    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX goal_runs_chat_active_idx
    ON goal_runs (chat_id, status)
    WHERE status IN ('running_worker', 'verifying', 'countdown_next', 'paused_needs_you', 'paused_user');

CREATE INDEX goal_runs_countdown_due_idx
    ON goal_runs (countdown_until)
    WHERE status = 'countdown_next' AND countdown_until IS NOT NULL;

CREATE INDEX goal_runs_needs_you_idx
    ON goal_runs (workspace_id, updated_at DESC)
    WHERE status = 'paused_needs_you';

CREATE TRIGGER realtime_change_ins AFTER INSERT ON goal_runs
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

CREATE TRIGGER realtime_change_upd AFTER UPDATE ON goal_runs
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

CREATE TABLE goal_iterations (
    id                   uuid PRIMARY KEY DEFAULT uuid_v7(),
    goal_run_id          uuid NOT NULL REFERENCES goal_runs(id) ON DELETE CASCADE,
    iteration_num        int NOT NULL,
    worker_turn_id       uuid REFERENCES run_turns(id) ON DELETE SET NULL,
    verifier_turn_id     uuid REFERENCES run_turns(id) ON DELETE SET NULL,
    brief_in             text NOT NULL DEFAULT '',
    progress_json        jsonb NOT NULL DEFAULT '{}'::jsonb,
    checkpoint_sha       text NOT NULL DEFAULT '',
    checkpoint_id        uuid REFERENCES turn_checkpoints(id) ON DELETE SET NULL,
    files_changed_count  int NOT NULL DEFAULT 0,
    criteria_met_count   int NOT NULL DEFAULT 0,
    criteria_total_count int NOT NULL DEFAULT 0,
    verdict_status       text NOT NULL DEFAULT 'pending'
        CHECK (verdict_status IN ('pending', 'met', 'not_done', 'blocked', 'error')),
    verdict_json         jsonb NOT NULL DEFAULT '{}'::jsonb,
    integrity_flags_json jsonb NOT NULL DEFAULT '[]'::jsonb,
    next_brief           text NOT NULL DEFAULT '',
    brief_hash           text NOT NULL DEFAULT '',
    worker_tokens        bigint NOT NULL DEFAULT 0,
    verifier_tokens      bigint NOT NULL DEFAULT 0,
    worker_cost_usd      double precision NOT NULL DEFAULT 0.0,
    verifier_cost_usd    double precision NOT NULL DEFAULT 0.0,
    duration_sec         int NOT NULL DEFAULT 0,
    rewound_at           timestamptz,
    created_at           timestamptz NOT NULL DEFAULT now(),
    completed_at         timestamptz,
    UNIQUE (goal_run_id, iteration_num)
);

CREATE INDEX goal_iterations_goal_idx
    ON goal_iterations (goal_run_id, iteration_num);

CREATE TABLE goal_proposals (
    id                     uuid PRIMARY KEY DEFAULT uuid_v7(),
    workspace_id           uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    chat_id                uuid NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    turn_id                uuid REFERENCES run_turns(id) ON DELETE SET NULL,
    proposed_by_persona_id uuid REFERENCES personas(id) ON DELETE SET NULL,
    mode                   text NOT NULL CHECK (mode IN ('suggestion', 'contract')),
    rationale_bullets_json jsonb NOT NULL DEFAULT '[]'::jsonb,
    estimate_json          jsonb NOT NULL DEFAULT '{}'::jsonb,
    draft_contract_json    jsonb NOT NULL DEFAULT '{}'::jsonb,
    status                 text NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'accepted', 'dismissed', 'superseded')),
    created_at             timestamptz NOT NULL DEFAULT now(),
    decided_at             timestamptz
);

CREATE INDEX goal_proposals_chat_idx
    ON goal_proposals (chat_id, created_at DESC);

CREATE INDEX goal_proposals_pending_idx
    ON goal_proposals (chat_id)
    WHERE status = 'pending';

CREATE TRIGGER realtime_change_ins AFTER INSERT ON goal_proposals
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

CREATE TRIGGER realtime_change_upd AFTER UPDATE ON goal_proposals
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

CREATE TABLE goal_chat_settings (
    chat_id                   uuid PRIMARY KEY REFERENCES chat_sessions(id) ON DELETE CASCADE,
    suppress_goal_suggestions boolean NOT NULL DEFAULT false,
    updated_at                timestamptz NOT NULL DEFAULT now()
);

CREATE TRIGGER realtime_change_ins AFTER INSERT ON goal_chat_settings
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

CREATE TRIGGER realtime_change_upd AFTER UPDATE ON goal_chat_settings
    REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT
    EXECUTE FUNCTION notify_chat_change('chat.updated', 'chat_id');

ALTER TABLE run_turns DROP CONSTRAINT IF EXISTS run_turns_trigger_check;
ALTER TABLE run_turns ADD CONSTRAINT run_turns_trigger_check
    CHECK (trigger IN (
        'start',
        'approval',
        'comment',
        'resume',
        'delegation',
        'image_followup',
        'pr_gate_remediation',
        'goal_worker',
        'goal_verifier'
    ));

-- +goose Down
UPDATE run_turns SET trigger = 'resume' WHERE trigger IN ('goal_worker', 'goal_verifier');
ALTER TABLE run_turns DROP CONSTRAINT IF EXISTS run_turns_trigger_check;
ALTER TABLE run_turns ADD CONSTRAINT run_turns_trigger_check
    CHECK (trigger IN (
        'start',
        'approval',
        'comment',
        'resume',
        'delegation',
        'image_followup',
        'pr_gate_remediation'
    ));
DROP TABLE IF EXISTS goal_chat_settings;
DROP TABLE IF EXISTS goal_proposals;
DROP TABLE IF EXISTS goal_iterations;
DROP TABLE IF EXISTS goal_runs;
