-- +goose Up
-- A page icon can illustrate a link card but cannot stand in for the
-- subject of a photo. The image URL alone need not identify an icon.
ALTER TABLE link_previews ADD COLUMN image_is_icon boolean NOT NULL DEFAULT false;

-- +goose Down
ALTER TABLE link_previews DROP COLUMN image_is_icon;
