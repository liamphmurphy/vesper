-- +goose Up
-- The page a cited link finally resolved to (a search engine's redirect link
-- is what the reply cites; the publisher is what identifies the photo) and the
-- preview image's pixel size, so photo selection needs no client-side decode.
ALTER TABLE link_previews ADD COLUMN final_url text NOT NULL DEFAULT '',
    ADD COLUMN image_source text NOT NULL DEFAULT '',
    ADD COLUMN image_width integer,
    ADD COLUMN image_height integer,
    -- Brightness-gradient fingerprints, so a chat can recognise a photo it
    -- already showed under another URL, size or crop.
    ADD COLUMN image_hashes bigint[] NOT NULL DEFAULT '{}';

-- Photos the server chose for an assistant reply, with the fingerprints of
-- what the conversation has shown. NULL means the photo pass has not run.
ALTER TABLE chat_messages ADD COLUMN photos jsonb;

-- +goose Down
ALTER TABLE chat_messages DROP COLUMN photos;
ALTER TABLE link_previews DROP COLUMN image_hashes, DROP COLUMN image_height, DROP COLUMN image_width,
    DROP COLUMN image_source, DROP COLUMN final_url;
