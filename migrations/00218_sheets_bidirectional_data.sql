-- +goose Up
-- Bidirectional Data Layer: live Sheet <-> Knowledge Base bindings, smart refreshable
-- CSV/OFX/QIF/PDF/HTTP data feeds with local auto-categorization rules, and native Sheet charts.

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

-- +goose Down
DROP TABLE IF EXISTS sheet_charts;
DROP TABLE IF EXISTS sheet_data_feeds;
DROP TABLE IF EXISTS sheet_base_bindings;
