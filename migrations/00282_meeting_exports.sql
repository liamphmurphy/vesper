-- +goose Up
-- A path alone is not authority to replace a Knowledge page.
ALTER TABLE meeting_recordings ADD COLUMN exported_page_id uuid, ADD COLUMN exported_version_id uuid;
ALTER TABLE reminders ADD COLUMN meeting_ref text;
WITH existing AS (
    SELECT id, workspace_id, user_id, substring(notes from '(\[Meeting [0-9a-f-]{36}/[^]]+\])$') AS marker FROM reminders
), first_seen AS (
    SELECT DISTINCT ON (workspace_id,user_id,marker) id, marker FROM existing WHERE marker IS NOT NULL
    ORDER BY workspace_id,user_id,marker,id
)
UPDATE reminders SET meeting_ref=marker FROM first_seen WHERE reminders.id=first_seen.id;
CREATE UNIQUE INDEX reminders_meeting_identity ON reminders(workspace_id,user_id,meeting_ref) WHERE meeting_ref IS NOT NULL;

-- +goose Down
ALTER TABLE reminders DROP COLUMN meeting_ref;
ALTER TABLE meeting_recordings DROP COLUMN exported_page_id, DROP COLUMN exported_version_id;
