-- +goose Up
-- Optional presentation data. Never interpolate artwork into a worker prompt.
CREATE TABLE wisp_characters (
    goal_id uuid PRIMARY KEY REFERENCES goal_runs(id) ON DELETE CASCADE,
    character_svg text NOT NULL CHECK (octet_length(character_svg) BETWEEN 1 AND 32768)
);

-- +goose Down
DROP TABLE wisp_characters;
