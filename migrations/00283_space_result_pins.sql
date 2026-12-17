-- +goose Up
-- Keep a reference to one output, not a copy of the containing conversation.
CREATE TABLE space_result_pins (
    space_id uuid NOT NULL REFERENCES chat_spaces(id) ON DELETE CASCADE,
    message_id uuid NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    result_key text NOT NULL,
    title text NOT NULL,
    kind text NOT NULL,
    samples jsonb NOT NULL DEFAULT '[]',
    pinned_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (space_id, message_id, result_key)
);
CREATE INDEX space_result_pins_message ON space_result_pins(message_id);
-- +goose Down
DROP TABLE space_result_pins;
