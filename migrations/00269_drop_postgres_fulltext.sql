-- +goose Up
-- Keyword search moved to the unified index (vesper-search, Tantivy): no
-- query reads these full-text indexes any more, and each one cost a GIN
-- update on every write. artifacts.search_text stays (the index reads it),
-- and so does the generated artifacts.search column, which the artifact
-- models still map; only its GIN index goes.
DROP INDEX IF EXISTS chat_messages_search;
DROP INDEX IF EXISTS meeting_recordings_search_idx;
DROP INDEX IF EXISTS mail_messages_search_idx;
DROP INDEX IF EXISTS memories_search;
DROP FUNCTION IF EXISTS memory_search_vector(text, text, text, text[]);
DROP INDEX IF EXISTS artifacts_search_idx;

-- +goose Down
CREATE INDEX artifacts_search_idx ON artifacts USING gin (search);
-- +goose StatementBegin
CREATE FUNCTION memory_search_vector(title text, summary text, body text, tags text[])
RETURNS tsvector LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT setweight(to_tsvector('english'::regconfig, title), 'A')
      || setweight(to_tsvector('english'::regconfig, array_to_string(tags, ' ')), 'A')
      || setweight(to_tsvector('english'::regconfig, summary), 'B')
      || setweight(to_tsvector('english'::regconfig, body), 'C')
$$;
-- +goose StatementEnd
CREATE INDEX memories_search ON memories USING gin (memory_search_vector(title, summary, body, tags));
CREATE INDEX mail_messages_search_idx ON mail_messages USING gin (to_tsvector('english'::regconfig, ((((((subject || ' '::text) || from_name) || ' '::text) || from_email) || ' '::text) || snippet)));
CREATE INDEX meeting_recordings_search_idx ON meeting_recordings USING gin (to_tsvector('english'::regconfig, ((((title || ' '::text) || transcript_text) || ' '::text) || summary_md)));
CREATE INDEX chat_messages_search ON chat_messages USING gin (to_tsvector('english', left(body_md, 200000)));
