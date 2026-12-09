-- +goose Up
-- Native Home Screen cards: ephemeral persona-posted cards (with TTL) and
-- Custom App pushed native SwiftUI cards surfaced on /home.

CREATE TABLE home_cards (
  id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id        UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  source         TEXT NOT NULL CHECK (source IN ('persona', 'custom_app', 'system')),
  source_id      TEXT NOT NULL DEFAULT '',
  source_label   TEXT NOT NULL DEFAULT '',
  source_slug    TEXT NOT NULL DEFAULT '',
  category       TEXT NOT NULL DEFAULT 'general'
                   CHECK (category IN ('personal', 'engineering', 'general')),
  kind           TEXT NOT NULL DEFAULT 'metric'
                   CHECK (kind IN ('metric', 'list', 'timeline', 'alert', 'checklist')),
  title          TEXT NOT NULL,
  subtitle       TEXT NOT NULL DEFAULT '',
  metric_value   TEXT NOT NULL DEFAULT '',
  metric_delta   TEXT NOT NULL DEFAULT '',
  items_json     JSONB NOT NULL DEFAULT '[]'::jsonb,
  sparkline_json JSONB NOT NULL DEFAULT '[]'::jsonb,
  accent         TEXT NOT NULL DEFAULT '',
  href           TEXT NOT NULL DEFAULT '',
  actions_json   JSONB NOT NULL DEFAULT '[]'::jsonb,
  priority       INTEGER NOT NULL DEFAULT 50 CHECK (priority >= 0 AND priority <= 100),
  expires_at     TIMESTAMPTZ,
  dismissed_at   TIMESTAMPTZ,
  created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX home_cards_active_idx
  ON home_cards (workspace_id, user_id, priority DESC, created_at DESC)
  WHERE dismissed_at IS NULL;

CREATE INDEX home_cards_source_idx
  ON home_cards (workspace_id, user_id, source, source_id)
  WHERE dismissed_at IS NULL;

CREATE TRIGGER home_cards_notify_insert AFTER INSERT ON home_cards
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('home.updated', 'id');
CREATE TRIGGER home_cards_notify_update AFTER UPDATE ON home_cards
  REFERENCING NEW TABLE AS new_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('home.updated', 'id');
CREATE TRIGGER home_cards_notify_delete AFTER DELETE ON home_cards
  REFERENCING OLD TABLE AS old_rows
  FOR EACH STATEMENT EXECUTE FUNCTION notify_entity_change('home.updated', 'id');

-- +goose Down
DROP TABLE IF EXISTS home_cards;
