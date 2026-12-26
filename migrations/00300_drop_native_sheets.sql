-- +goose Up
-- Remove Native Sheets: nothing used it (no workbooks) and a spreadsheet
-- engine can't compete with Excel, Numbers or LibreOffice. Spreadsheet
-- files will be previewed in Knowledge instead. The workbook pages go with
-- the workbooks, and 'sheet' leaves the semantic source kinds.
DROP TRIGGER artifacts_sheet_delete ON artifacts;
DROP TRIGGER artifacts_sheet_title ON artifacts;
DROP TRIGGER sheet_workbooks_page_meta ON sheet_workbooks;
DROP TRIGGER sheet_workbooks_page ON sheet_workbooks;
DROP FUNCTION sheet_page_on_delete();
DROP FUNCTION sheet_page_title_to_workbook();
DROP FUNCTION sheet_page_on_update();
DROP FUNCTION sheet_page_on_insert();
DROP FUNCTION ensure_sheet_page(uuid);

DELETE FROM artifacts WHERE sheet_workbook_id IS NOT NULL;
ALTER TABLE artifacts DROP CONSTRAINT artifacts_sheet_pages, DROP COLUMN sheet_workbook_id;

DROP TABLE IF EXISTS sheet_charts;
DROP TABLE IF EXISTS sheet_data_feeds;
DROP TABLE IF EXISTS sheet_base_bindings;
DROP TABLE IF EXISTS sheet_proposals;
DROP TABLE IF EXISTS sheet_workbooks;

DELETE FROM search_outbox WHERE kind = 'sheet';
DELETE FROM semantic_embeddings WHERE source_kind = 'sheet';
DELETE FROM chat_context_preferences WHERE source_kind = 'sheet';
DELETE FROM semantic_source_settings WHERE source_kind = 'sheet';

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT semantic_embeddings_source_kind_check,
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation'
  ));

ALTER TABLE chat_context_preferences
  DROP CONSTRAINT chat_context_preferences_source_kind_check,
  ADD CONSTRAINT chat_context_preferences_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation'
  ));

ALTER TABLE semantic_source_settings
  DROP CONSTRAINT semantic_source_settings_source_kind_check,
  ADD CONSTRAINT semantic_source_settings_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation'
  ));

-- +goose Down
-- Restores the tables, the page link and the 'sheet' source kind, not the
-- deleted rows, the Knowledge pages' triggers or the search outbox triggers.
ALTER TABLE semantic_source_settings
  DROP CONSTRAINT semantic_source_settings_source_kind_check,
  ADD CONSTRAINT semantic_source_settings_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  ));

ALTER TABLE chat_context_preferences
  DROP CONSTRAINT chat_context_preferences_source_kind_check,
  ADD CONSTRAINT chat_context_preferences_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  ));

ALTER TABLE semantic_embeddings
  DROP CONSTRAINT semantic_embeddings_source_kind_check,
  ADD CONSTRAINT semantic_embeddings_source_kind_check
  CHECK (source_kind IN (
    'page', 'memory', 'chat', 'library',
    'recording', 'mail', 'calendar', 'annotation', 'sheet'
  ));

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

CREATE TABLE sheet_base_bindings (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  workbook_id    uuid NOT NULL REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  sheet_name     text NOT NULL,
  base_id        uuid REFERENCES knowledge_bases(id) ON DELETE SET NULL,
  base_name      text NOT NULL DEFAULT '',
  query_json     jsonb NOT NULL DEFAULT '{}'::jsonb,
  columns_json   jsonb NOT NULL DEFAULT '[]'::jsonb,
  two_way        boolean NOT NULL DEFAULT true,
  last_synced_at timestamptz,
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workbook_id, sheet_name)
);

CREATE INDEX sheet_base_bindings_workbook_idx
  ON sheet_base_bindings (workbook_id);

CREATE TABLE sheet_data_feeds (
  id                    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id          uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id               uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  workbook_id           uuid NOT NULL REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  sheet_name            text NOT NULL,
  name                  text NOT NULL,
  kind                  text NOT NULL CHECK (kind IN ('csv', 'ofx', 'qif', 'pdf_statement', 'http_request')),
  http_request_id       uuid REFERENCES http_requests(id) ON DELETE SET NULL,
  json_path             text NOT NULL DEFAULT '',
  dedup_columns_json    jsonb NOT NULL DEFAULT '[]'::jsonb,
  category_rules_json   jsonb NOT NULL DEFAULT '[]'::jsonb,
  auto_categorize_local boolean NOT NULL DEFAULT false,
  schedule_minutes      integer NOT NULL DEFAULT 0 CHECK (schedule_minutes >= 0),
  last_run_at           timestamptz,
  last_status           text NOT NULL DEFAULT '' CHECK (last_status IN ('', 'ok', 'error')),
  last_error            text NOT NULL DEFAULT '',
  rows_imported         integer NOT NULL DEFAULT 0,
  created_at            timestamptz NOT NULL DEFAULT now(),
  updated_at            timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX sheet_data_feeds_workbook_idx
  ON sheet_data_feeds (workbook_id, updated_at DESC);

CREATE TABLE sheet_charts (
  id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id         uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  workbook_id     uuid NOT NULL REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  sheet_name      text NOT NULL,
  title           text NOT NULL,
  chart_type      text NOT NULL CHECK (chart_type IN ('line', 'bar', 'stacked_bar', 'area', 'waterfall', 'pie')),
  range_a1        text NOT NULL DEFAULT '',
  category_col    text NOT NULL DEFAULT '',
  value_cols_json jsonb NOT NULL DEFAULT '[]'::jsonb,
  options_json    jsonb NOT NULL DEFAULT '{}'::jsonb,
  position        integer NOT NULL DEFAULT 0,
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX sheet_charts_workbook_idx
  ON sheet_charts (workbook_id, position ASC, created_at ASC);

ALTER TABLE artifacts
  ADD COLUMN sheet_workbook_id uuid UNIQUE REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  ADD CONSTRAINT artifacts_sheet_pages CHECK (sheet_workbook_id IS NULL OR (type = 'note' AND canvas_id IS NULL));
