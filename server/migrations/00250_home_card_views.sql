-- +goose Up
-- Optional toggleable sub-views (e.g. Net Worth vs Budget Health) on native Home cards.

ALTER TABLE home_cards
  ADD COLUMN IF NOT EXISTS views_json JSONB NOT NULL DEFAULT '[]'::jsonb;

-- +goose Down
ALTER TABLE home_cards
  DROP COLUMN IF EXISTS views_json;
