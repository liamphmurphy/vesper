-- +goose Up
-- Native GitHub PR Review Workbench: gated draft & persona-proposed reviews, inline comments
-- with AI pre-review promotions, and parallel multi-angle pre-review run logs.

CREATE TABLE pr_reviews (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id   uuid,
  persona_id   uuid,
  repo_owner   text NOT NULL,
  repo_name    text NOT NULL,
  pr_number    integer NOT NULL CHECK (pr_number > 0),
  pr_url       text NOT NULL DEFAULT '',
  title        text NOT NULL DEFAULT '',
  head_sha     text NOT NULL DEFAULT '',
  base_sha     text NOT NULL DEFAULT '',
  draft_event  text NOT NULL DEFAULT 'COMMENT' CHECK (draft_event IN ('COMMENT', 'APPROVE', 'REQUEST_CHANGES')),
  draft_body   text NOT NULL DEFAULT '',
  status       text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'pending_approval', 'submitted', 'rejected')),
  submitted_at timestamptz,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX pr_reviews_ws_repo_pr_idx
  ON pr_reviews (workspace_id, repo_owner, repo_name, pr_number, updated_at DESC);

CREATE TABLE pr_review_comments (
  id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  review_id         uuid NOT NULL REFERENCES pr_reviews(id) ON DELETE CASCADE,
  workspace_id      uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id           uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  path              text NOT NULL,
  line              integer NOT NULL CHECK (line >= 1),
  side              text NOT NULL DEFAULT 'RIGHT' CHECK (side IN ('RIGHT', 'LEFT')),
  start_line        integer,
  body              text NOT NULL,
  source            text NOT NULL DEFAULT 'user' CHECK (source IN ('user', 'ai_prereview', 'persona')),
  angle             text NOT NULL DEFAULT '' CHECK (angle IN ('', 'correctness', 'security', 'migrations_perf', 'tests')),
  severity          text NOT NULL DEFAULT '' CHECK (severity IN ('', 'blocker', 'warning', 'suggestion', 'nit')),
  status            text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'suggested', 'promoted', 'dismissed', 'submitted')),
  github_comment_id bigint,
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX pr_review_comments_review_path_line_idx
  ON pr_review_comments (review_id, path, line);

CREATE TABLE pr_prereview_runs (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  review_id      uuid REFERENCES pr_reviews(id) ON DELETE SET NULL,
  repo_owner     text NOT NULL,
  repo_name      text NOT NULL,
  pr_number      integer NOT NULL CHECK (pr_number > 0),
  head_sha       text NOT NULL DEFAULT '',
  status         text NOT NULL DEFAULT 'running' CHECK (status IN ('running', 'completed', 'failed')),
  angles_json    jsonb NOT NULL DEFAULT '[]'::jsonb,
  summary_md     text NOT NULL DEFAULT '',
  findings_count integer NOT NULL DEFAULT 0,
  created_at     timestamptz NOT NULL DEFAULT now(),
  finished_at    timestamptz
);

CREATE INDEX pr_prereview_runs_ws_repo_pr_idx
  ON pr_prereview_runs (workspace_id, repo_owner, repo_name, pr_number, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS pr_prereview_runs;
DROP TABLE IF EXISTS pr_review_comments;
DROP TABLE IF EXISTS pr_reviews;
