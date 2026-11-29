-- +goose Up
-- Native Sheets: workbooks and agent edit proposals.

CREATE TABLE sheet_workbooks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  space_id uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  title text NOT NULL,
  description text NOT NULL DEFAULT '',
  sheets_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  version int NOT NULL DEFAULT 1,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX sheet_workbooks_workspace_user_updated_idx
  ON sheet_workbooks (workspace_id, user_id, updated_at DESC);

CREATE TABLE sheet_proposals (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  workbook_id uuid NOT NULL REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id uuid,
  persona_id uuid,
  summary text NOT NULL DEFAULT '',
  ops_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'applied', 'rejected')),
  base_version int NOT NULL DEFAULT 1,
  created_at timestamptz NOT NULL DEFAULT now(),
  decided_at timestamptz
);

CREATE INDEX sheet_proposals_workbook_status_created_idx
  ON sheet_proposals (workbook_id, status, created_at DESC);

-- +goose Down
DROP TABLE sheet_proposals;
DROP TABLE sheet_workbooks;
