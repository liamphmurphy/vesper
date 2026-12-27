-- +goose Up
-- Optional features: built-in tools a workspace turns on in Settings →
-- Features (catalog: vesper_harness::agentdef::OptionalFeature). Off, the
-- default, a feature leaves the sidebar, its tools leave every chat's tool
-- list and its guidance leaves the prompt. Its data, and anything it already
-- runs, stays.
--
-- An existing workspace keeps on what it already relies on: Eval Studio once
-- it has a suite, and Event triggers or Folder sync while one is enabled, so
-- the screen that manages a running trigger or sync doesn't disappear.
ALTER TABLE workspaces
  ADD COLUMN enabled_features text[] NOT NULL DEFAULT '{}'
  CONSTRAINT workspaces_enabled_features_check CHECK (enabled_features <@ ARRAY[
    'reader', 'learning', 'recorder', 'http', 'triggers', 'folder_sync',
    'war_room', 'clusters', 'evals'
  ]::text[]);

UPDATE workspaces w SET enabled_features = array_remove(ARRAY[
  CASE WHEN EXISTS (SELECT 1 FROM workflow_triggers t
                     WHERE t.workspace_id = w.id AND t.enabled) THEN 'triggers' END,
  CASE WHEN EXISTS (SELECT 1 FROM knowledge_folder_syncs f
                     WHERE f.workspace_id = w.id AND f.enabled) THEN 'folder_sync' END,
  CASE WHEN EXISTS (SELECT 1 FROM eval_suites s
                     WHERE s.workspace_id = w.id) THEN 'evals' END
]::text[], NULL);

-- +goose Down
ALTER TABLE workspaces DROP COLUMN enabled_features;
