-- +goose Up
-- Knowledge Bases: saved structured views (table, board, gallery) over Knowledge
-- pages with deterministic filters, sorts, computed columns, and grouping.
-- Durable user data: exported automatically by transfer.

CREATE TABLE knowledge_bases (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  name         text NOT NULL,
  description  text NOT NULL DEFAULT '',
  folder       text NOT NULL DEFAULT '',
  view_type    text NOT NULL DEFAULT 'table' CHECK (view_type IN ('table', 'board', 'gallery')),
  spec         jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX knowledge_bases_workspace_updated_idx
  ON knowledge_bases (workspace_id, updated_at DESC);

-- +goose Down
DROP TABLE IF EXISTS knowledge_bases;
