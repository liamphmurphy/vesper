-- +goose Up
-- Native Sheets workbooks are Knowledge pages, following the same pattern as decks and designs
-- (00130_canvas_pages.sql). The workbook stays in sheet_workbooks (keeping its sheets JSON,
-- formulas, proposals, Base bindings, data feeds, charts and sheet_* persona tools), and a
-- private Knowledge page links to it: the page is where it lives in Knowledge (its path,
-- folder, tags, properties, backlinks, search), and the workbook is its body.
ALTER TABLE artifacts
  ADD COLUMN sheet_workbook_id uuid UNIQUE REFERENCES sheet_workbooks(id) ON DELETE CASCADE,
  ADD CONSTRAINT artifacts_sheet_pages CHECK (sheet_workbook_id IS NULL OR (type = 'note' AND canvas_id IS NULL));

-- +goose StatementBegin
-- The page for a sheet workbook, at Sheets/<title> (" (2)", " (3)"… when the owner already has
-- a page there), private to the workbook's owner. Does nothing when the page already exists.
CREATE FUNCTION ensure_sheet_page(wid uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
  w record;
  clean_title text;
  base text;
  candidate text;
  n int := 1;
  aid uuid;
  vid uuid;
BEGIN
  SELECT id, workspace_id, user_id, title, description, created_at, updated_at
    INTO w
    FROM sheet_workbooks
   WHERE id = wid;
  IF NOT FOUND OR EXISTS (SELECT 1 FROM artifacts WHERE sheet_workbook_id = wid) THEN
    RETURN;
  END IF;
  clean_title := coalesce(nullif(left(btrim(w.title), 300), ''), 'Untitled Sheet');
  -- A slash in a title would make folders out of it.
  base := 'Sheets/' || replace(clean_title, '/', '-');
  candidate := base;
  WHILE EXISTS (
    SELECT 1 FROM artifacts a
     WHERE a.workspace_id = w.workspace_id AND lower(a.path) = lower(candidate)
       AND (a.audience <> 'private' OR a.owner_user_id = w.user_id)
  ) LOOP
    n := n + 1;
    candidate := base || ' (' || n || ')';
  END LOOP;
  INSERT INTO artifacts (workspace_id, type, title, summary, author_type, author_id, path, audience,
                         owner_user_id, sheet_workbook_id, created_at, updated_at)
  VALUES (w.workspace_id, 'note', clean_title, w.description, 'user', w.user_id, candidate, 'private',
          w.user_id, w.id, w.created_at, w.updated_at)
  RETURNING id INTO aid;
  -- A published first version, empty: the page's tags and properties live on its versions, and a
  -- page without one doesn't open. Its body is the workbook.
  INSERT INTO artifact_versions (artifact_id, seq, label, body_md, created_by_type, created_by_id, state, created_at)
  VALUES (aid, 1, 'v1', '', 'user', w.user_id, 'published', w.created_at)
  RETURNING id INTO vid;
  UPDATE artifacts SET current_version_id = vid WHERE id = aid;
END $$;

-- Every sheet workbook gets its Knowledge page as it's made, whether from Knowledge, the Sheets
-- API, or a persona's sheet_create tool.
CREATE FUNCTION sheet_page_on_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM ensure_sheet_page(NEW.id);
  RETURN NEW;
END $$;

-- A workbook's title, description and updated_at flow to its Knowledge page (its path stays where
-- the person put it).
CREATE FUNCTION sheet_page_on_update() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  clean_title text;
BEGIN
  clean_title := coalesce(nullif(left(btrim(NEW.title), 300), ''), 'Untitled Sheet');
  UPDATE artifacts
     SET title = clean_title,
         summary = NEW.description,
         updated_at = greatest(updated_at, NEW.updated_at)
   WHERE sheet_workbook_id = NEW.id
     AND (
       title IS DISTINCT FROM clean_title
       OR summary IS DISTINCT FROM NEW.description
       OR updated_at < NEW.updated_at
     );
  RETURN NEW;
END $$;

-- A page renamed in Knowledge renames its workbook, so the next rename of either doesn't undo
-- the other. Each trigger stops when the titles match.
CREATE FUNCTION sheet_page_title_to_workbook() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  UPDATE sheet_workbooks SET title = left(NEW.title, 200), updated_at = now()
   WHERE id = NEW.sheet_workbook_id
     AND title IS DISTINCT FROM left(NEW.title, 200)
     AND length(btrim(NEW.title)) > 0;
  RETURN NEW;
END $$;

-- Deleting the page deletes the workbook it is: the two are one thing in Knowledge.
CREATE FUNCTION sheet_page_on_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  DELETE FROM sheet_workbooks WHERE id = OLD.sheet_workbook_id;
  RETURN OLD;
END $$;
-- +goose StatementEnd

CREATE TRIGGER sheet_workbooks_page AFTER INSERT ON sheet_workbooks
  FOR EACH ROW EXECUTE FUNCTION sheet_page_on_insert();
CREATE TRIGGER sheet_workbooks_page_meta AFTER UPDATE OF title, description, updated_at ON sheet_workbooks
  FOR EACH ROW WHEN (
    NEW.title IS DISTINCT FROM OLD.title
    OR NEW.description IS DISTINCT FROM OLD.description
    OR NEW.updated_at IS DISTINCT FROM OLD.updated_at
  ) EXECUTE FUNCTION sheet_page_on_update();
CREATE TRIGGER artifacts_sheet_title AFTER UPDATE OF title ON artifacts
  FOR EACH ROW WHEN (OLD.sheet_workbook_id IS NOT NULL AND NEW.title IS DISTINCT FROM OLD.title)
  EXECUTE FUNCTION sheet_page_title_to_workbook();
CREATE TRIGGER artifacts_sheet_delete AFTER DELETE ON artifacts
  FOR EACH ROW WHEN (OLD.sheet_workbook_id IS NOT NULL)
  EXECUTE FUNCTION sheet_page_on_delete();

-- Existing workbooks, oldest first so the earliest keeps the plain path.
-- +goose StatementBegin
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT id FROM sheet_workbooks ORDER BY created_at, id LOOP
    PERFORM ensure_sheet_page(r.id);
  END LOOP;
END $$;
-- +goose StatementEnd

-- +goose Down
DROP TRIGGER artifacts_sheet_delete ON artifacts;
DROP TRIGGER artifacts_sheet_title ON artifacts;
DROP TRIGGER sheet_workbooks_page_meta ON sheet_workbooks;
DROP TRIGGER sheet_workbooks_page ON sheet_workbooks;
DROP FUNCTION sheet_page_on_delete();
DROP FUNCTION sheet_page_title_to_workbook();
DROP FUNCTION sheet_page_on_update();
DROP FUNCTION sheet_page_on_insert();
DROP FUNCTION ensure_sheet_page(uuid);
-- The pages go (the delete trigger is gone, so their workbooks stay in sheet_workbooks).
DELETE FROM artifacts WHERE sheet_workbook_id IS NOT NULL;
ALTER TABLE artifacts DROP CONSTRAINT artifacts_sheet_pages, DROP COLUMN sheet_workbook_id;
