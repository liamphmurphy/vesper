-- +goose Up
-- Structured coordinates on calendar events and saved places (Home, Work, favorite spots, dated hotel/trip stays).

ALTER TABLE calendar_events
  ADD COLUMN location_title text NOT NULL DEFAULT '',
  ADD COLUMN location_lat double precision,
  ADD COLUMN location_lng double precision;

CREATE TABLE saved_places (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  label text NOT NULL,
  kind text NOT NULL DEFAULT 'saved' CHECK (kind IN ('home', 'work', 'saved', 'stay')),
  location_title text NOT NULL DEFAULT '',
  address text NOT NULL DEFAULT '',
  lat double precision NOT NULL,
  lng double precision NOT NULL,
  active_from date,
  active_to date,
  notes text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX saved_places_ws_user_kind_idx
  ON saved_places (workspace_id, user_id, kind);

CREATE INDEX saved_places_ws_user_dates_idx
  ON saved_places (workspace_id, user_id, active_from, active_to)
  WHERE active_from IS NOT NULL;

-- +goose Down
DROP TABLE saved_places;

ALTER TABLE calendar_events
  DROP COLUMN location_lng,
  DROP COLUMN location_lat,
  DROP COLUMN location_title;
