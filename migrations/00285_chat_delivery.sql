-- +goose Up
ALTER TABLE chat_messages ADD COLUMN delivery_id uuid;
CREATE UNIQUE INDEX chat_delivery_receipt ON chat_messages(session_id, delivery_id)
    WHERE delivery_id IS NOT NULL;
-- +goose Down
ALTER TABLE chat_messages DROP COLUMN delivery_id;
