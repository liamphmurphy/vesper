-- +goose Up
-- Optional features: built-in tools a workspace turns on in Settings →
-- Workspace → Features (catalog: vesper_harness::agentdef::OptionalFeature).
-- Off, the default, a feature leaves the sidebar, its tools leave every
-- chat's tool list and its guidance leaves the prompt. Its data, and
-- anything it already runs, stays.
--
-- An existing workspace keeps on whatever it already uses, so upgrading
-- takes nothing away from anyone: a feature with data in the workspace, and
-- Event triggers or Folder sync while one is enabled (the screen that
-- manages a running trigger or sync mustn't disappear). Clusters keeps no
-- data of its own, so it starts off everywhere.
ALTER TABLE workspaces
  ADD COLUMN enabled_features text[] NOT NULL DEFAULT '{}'
  CONSTRAINT workspaces_enabled_features_check CHECK (enabled_features <@ ARRAY[
    'reader', 'learning', 'recorder', 'http', 'triggers', 'folder_sync',
    'war_room', 'clusters', 'evals'
  ]::text[]);

UPDATE workspaces w SET enabled_features = array_remove(ARRAY[
  CASE WHEN EXISTS (SELECT 1 FROM reader_annotations a
                     WHERE a.workspace_id = w.id) THEN 'reader' END,
  CASE WHEN EXISTS (SELECT 1 FROM retention_cards c WHERE c.workspace_id = w.id)
         OR EXISTS (SELECT 1 FROM learning_courses c WHERE c.workspace_id = w.id)
       THEN 'learning' END,
  CASE WHEN EXISTS (SELECT 1 FROM meeting_recordings r
                     WHERE r.workspace_id = w.id) THEN 'recorder' END,
  CASE WHEN EXISTS (SELECT 1 FROM http_workspaces h
                     WHERE h.workspace_id = w.id) THEN 'http' END,
  CASE WHEN EXISTS (SELECT 1 FROM workflow_triggers t
                     WHERE t.workspace_id = w.id AND t.enabled) THEN 'triggers' END,
  CASE WHEN EXISTS (SELECT 1 FROM knowledge_folder_syncs f
                     WHERE f.workspace_id = w.id AND f.enabled) THEN 'folder_sync' END,
  CASE WHEN EXISTS (SELECT 1 FROM war_room_sessions s
                     WHERE s.workspace_id = w.id) THEN 'war_room' END,
  CASE WHEN EXISTS (SELECT 1 FROM eval_suites s
                     WHERE s.workspace_id = w.id) THEN 'evals' END
]::text[], NULL);

-- +goose Down
ALTER TABLE workspaces DROP COLUMN enabled_features;
