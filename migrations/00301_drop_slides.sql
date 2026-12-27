-- +goose Up
-- Remove Slides: no persona tool could create a deck, and the only decks
-- were untitled tests. Presentation files will be previewed in Knowledge
-- instead. The decks go with their Knowledge pages, their versions,
-- comments and images; 'deck' and 'slides' leave the canvas kinds and the
-- space apps. A person's Slides app space keeps its chats: it becomes an
-- ordinary space, so no conversation is lost.
--
-- deck_blob_sweep and deck_assets_queue_blob() stay: Designs images queue
-- their released blobs through them. Deleting deck_assets rows below queues
-- the deck images, so the blob sweep removes them after its usual delay.

-- The page goes first; its delete trigger takes the deck canvas with it,
-- and the canvas takes its versions, comments and deck_assets rows.
DELETE FROM artifacts
 WHERE canvas_id IN (SELECT id FROM chat_canvases WHERE kind = 'deck');
DELETE FROM chat_canvases WHERE kind = 'deck';
UPDATE chat_spaces SET app = NULL WHERE app = 'slides';

DROP TABLE deck_assets;
DROP TABLE deck_themes;

ALTER TABLE chat_canvases
  DROP CONSTRAINT chat_canvases_kind_check,
  ADD CONSTRAINT chat_canvases_kind_check CHECK (kind IN ('text', 'svg', 'design'));

ALTER TABLE chat_spaces
  DROP CONSTRAINT chat_spaces_app_check,
  ADD CONSTRAINT chat_spaces_app_check
  CHECK (app IN ('docs', 'designs') OR app ~ '^custom:[a-z0-9][a-z0-9-]{0,47}$');

ALTER TABLE custom_apps
  DROP CONSTRAINT custom_apps_slug_check,
  ADD CONSTRAINT custom_apps_slug_check
  CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,47}$' AND slug NOT IN ('docs', 'designs', 'new'));

-- Only designs get a page now.
DROP TRIGGER chat_canvases_page ON chat_canvases;
CREATE TRIGGER chat_canvases_page AFTER INSERT ON chat_canvases
  FOR EACH ROW WHEN (NEW.kind = 'design') EXECUTE FUNCTION canvas_page_on_insert();

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION ensure_canvas_page(cid uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
  c record;
  base text;
  candidate text;
  n int := 1;
  aid uuid;
  vid uuid;
BEGIN
  SELECT cv.id, cv.kind, cv.title, cv.created_at, cv.updated_at, s.id AS session_id, s.workspace_id, s.created_by
    INTO c
    FROM chat_canvases cv JOIN chat_sessions s ON s.id = cv.session_id
   WHERE cv.id = cid;
  IF NOT FOUND OR c.kind <> 'design' OR EXISTS (SELECT 1 FROM artifacts WHERE canvas_id = cid) THEN
    RETURN;
  END IF;
  -- A slash in a title would make folders out of it.
  base := 'Designs/' || replace(c.title, '/', '-');
  candidate := base;
  WHILE EXISTS (
    SELECT 1 FROM artifacts a
     WHERE a.workspace_id = c.workspace_id AND lower(a.path) = lower(candidate)
       AND (a.audience <> 'private' OR a.owner_user_id = c.created_by)
  ) LOOP
    n := n + 1;
    candidate := base || ' (' || n || ')';
  END LOOP;
  INSERT INTO artifacts (workspace_id, type, title, author_type, author_id, path, audience, owner_user_id,
                         canvas_id, chat_session_id, created_at, updated_at)
  VALUES (c.workspace_id, 'note', c.title, 'user', c.created_by, candidate, 'private', c.created_by,
          c.id, c.session_id, c.created_at, c.updated_at)
  RETURNING id INTO aid;
  -- A published first version, empty: the page's tags and properties live on its versions, and a
  -- page without one doesn't open. Its body is the canvas.
  INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id, state, created_at)
  VALUES (aid, 1, 'v1', '', 'user', c.created_by, 'published', c.created_at)
  RETURNING id INTO vid;
  UPDATE artifacts SET current_version_id = vid WHERE id = aid;
END $$;
-- +goose StatementEnd

-- +goose Down
-- Restores the tables, the 'deck' kind, the 'slides' app and the page
-- function and trigger for decks, not the deleted decks, pages, chats or
-- images.
CREATE TABLE deck_assets (
  canvas_id    uuid NOT NULL REFERENCES chat_canvases(id) ON DELETE CASCADE,
  id           text NOT NULL CHECK (id ~ '^a_[a-z0-9_]{1,40}$'),
  workspace_id uuid NOT NULL,
  user_id      uuid NOT NULL,
  blob_key     text NOT NULL,
  mime         text NOT NULL CHECK (mime IN ('image/png', 'image/jpeg')),
  width        integer NOT NULL CHECK (width > 0),
  height       integer NOT NULL CHECK (height > 0),
  size_bytes   bigint NOT NULL CHECK (size_bytes > 0),
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (canvas_id, id)
);
CREATE INDEX deck_assets_owner ON deck_assets (workspace_id, user_id);
CREATE INDEX deck_assets_blob ON deck_assets (blob_key);
CREATE TRIGGER deck_assets_queue_blob AFTER DELETE ON deck_assets
  FOR EACH ROW EXECUTE FUNCTION deck_assets_queue_blob();

CREATE TABLE deck_themes (
  id           uuid PRIMARY KEY DEFAULT uuid_v7(),
  workspace_id uuid NOT NULL,
  user_id      uuid NOT NULL,
  name         text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 60),
  fonts        jsonb NOT NULL,
  colors       jsonb NOT NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX deck_themes_owner_name ON deck_themes (workspace_id, user_id, lower(name));

ALTER TABLE chat_canvases
  DROP CONSTRAINT chat_canvases_kind_check,
  ADD CONSTRAINT chat_canvases_kind_check CHECK (kind IN ('text', 'svg', 'deck', 'design'));

ALTER TABLE chat_spaces
  DROP CONSTRAINT chat_spaces_app_check,
  ADD CONSTRAINT chat_spaces_app_check
  CHECK (app IN ('docs', 'slides', 'designs') OR app ~ '^custom:[a-z0-9][a-z0-9-]{0,47}$');

ALTER TABLE custom_apps
  DROP CONSTRAINT custom_apps_slug_check,
  ADD CONSTRAINT custom_apps_slug_check
  CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,47}$' AND slug NOT IN ('docs', 'slides', 'designs', 'new'));

DROP TRIGGER chat_canvases_page ON chat_canvases;
CREATE TRIGGER chat_canvases_page AFTER INSERT ON chat_canvases
  FOR EACH ROW WHEN (NEW.kind IN ('deck', 'design')) EXECUTE FUNCTION canvas_page_on_insert();

-- +goose StatementBegin
CREATE OR REPLACE FUNCTION ensure_canvas_page(cid uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
  c record;
  base text;
  candidate text;
  n int := 1;
  aid uuid;
  vid uuid;
BEGIN
  SELECT cv.id, cv.kind, cv.title, cv.created_at, cv.updated_at, s.id AS session_id, s.workspace_id, s.created_by
    INTO c
    FROM chat_canvases cv JOIN chat_sessions s ON s.id = cv.session_id
   WHERE cv.id = cid;
  IF NOT FOUND OR c.kind NOT IN ('deck', 'design') OR EXISTS (SELECT 1 FROM artifacts WHERE canvas_id = cid) THEN
    RETURN;
  END IF;
  -- A slash in a title would make folders out of it.
  base := CASE c.kind WHEN 'deck' THEN 'Slides/' ELSE 'Designs/' END || replace(c.title, '/', '-');
  candidate := base;
  WHILE EXISTS (
    SELECT 1 FROM artifacts a
     WHERE a.workspace_id = c.workspace_id AND lower(a.path) = lower(candidate)
       AND (a.audience <> 'private' OR a.owner_user_id = c.created_by)
  ) LOOP
    n := n + 1;
    candidate := base || ' (' || n || ')';
  END LOOP;
  INSERT INTO artifacts (workspace_id, type, title, author_type, author_id, path, audience, owner_user_id,
                         canvas_id, chat_session_id, created_at, updated_at)
  VALUES (c.workspace_id, 'note', c.title, 'user', c.created_by, candidate, 'private', c.created_by,
          c.id, c.session_id, c.created_at, c.updated_at)
  RETURNING id INTO aid;
  -- A published first version, empty: the page's tags and properties live on its versions, and a
  -- page without one doesn't open. Its body is the canvas.
  INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id, state, created_at)
  VALUES (aid, 1, 'v1', '', 'user', c.created_by, 'published', c.created_at)
  RETURNING id INTO vid;
  UPDATE artifacts SET current_version_id = vid WHERE id = aid;
END $$;
-- +goose StatementEnd
