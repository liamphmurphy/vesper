-- +goose Up
-- Old batches can mix Spaces. Discard the cache and invalidate outstanding
-- claims before separating personal (NULL) and Space starters.
DELETE FROM chat_suggestions;
ALTER TABLE chat_suggestions
    DROP CONSTRAINT chat_suggestions_pkey,
    ADD COLUMN space_id uuid REFERENCES chat_spaces(id) ON DELETE CASCADE,
    ADD UNIQUE NULLS NOT DISTINCT (workspace_id, user_id, space_id);

-- +goose Down
DELETE FROM chat_suggestions WHERE space_id IS NOT NULL;
ALTER TABLE chat_suggestions
    DROP COLUMN space_id,
    ADD PRIMARY KEY (workspace_id, user_id);
