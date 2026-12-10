-- +goose Up
-- Living Memory Engine: reviewable insights surfaced by the local background
-- Sleep Consolidator (contradicting memories, stale memories needing refresh,
-- and unlinked cross-note/memory synthesis clusters). Exported with user data
-- so dismissed/accepted decisions persist across machines.

CREATE TABLE memory_insights (
  id           uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  persona_id   uuid REFERENCES personas(id) ON DELETE CASCADE,
  kind         text NOT NULL CHECK (kind IN ('contradiction', 'stale', 'synthesis')),
  status       text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'accepted', 'dismissed')),
  fingerprint  text NOT NULL,
  title        text NOT NULL,
  summary      text NOT NULL DEFAULT '',
  detail       text NOT NULL DEFAULT '',
  source_refs  jsonb NOT NULL DEFAULT '[]'::jsonb,
  confidence   double precision NOT NULL DEFAULT 0,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  resolved_at  timestamptz
);

CREATE UNIQUE INDEX memory_insights_fingerprint_idx
  ON memory_insights (workspace_id, user_id, fingerprint);

CREATE INDEX memory_insights_list_idx
  ON memory_insights (workspace_id, user_id, status, kind, created_at DESC);

-- +goose Down
DROP TABLE IF EXISTS memory_insights;
