-- +goose Up
-- Guided PR review: the changed files a reviewer has marked viewed, each with
-- the hash of the diff they saw, so a later push un-views only what changed.

CREATE TABLE pr_file_views (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  repo_owner   text NOT NULL,
  repo_name    text NOT NULL,
  pr_number    integer NOT NULL CHECK (pr_number > 0),
  path         text NOT NULL,
  patch_hash   text NOT NULL,
  viewed_at    timestamptz NOT NULL DEFAULT now()
);

-- repo_owner and repo_name are stored lower-cased, as GitHub treats them.
CREATE UNIQUE INDEX pr_file_views_ws_user_pr_path_idx
  ON pr_file_views (workspace_id, user_id, repo_owner, repo_name, pr_number, path);

-- +goose Down
DROP TABLE IF EXISTS pr_file_views;
