-- +goose Up
-- The chat a module was started from, and the turn that started it, so that
-- chat can show the module's card under that turn's reply without relying on
-- the reply to link it. chat_id stays the module's hidden tutor chat.
ALTER TABLE learning_courses
  ADD COLUMN origin_chat_id uuid REFERENCES chat_sessions(id) ON DELETE SET NULL,
  ADD COLUMN origin_run_id uuid REFERENCES runs(id) ON DELETE SET NULL;
CREATE INDEX learning_courses_origin_chat ON learning_courses (origin_chat_id, created_at)
  WHERE origin_chat_id IS NOT NULL;

-- +goose Down
DROP INDEX learning_courses_origin_chat;
ALTER TABLE learning_courses DROP COLUMN origin_run_id, DROP COLUMN origin_chat_id;
