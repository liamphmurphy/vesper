-- +goose Up
-- Track monotonic revisions on custom_app_databases so the server's local WAL
-- SQLite cache can serve concurrent read-only queries without taking a Postgres
-- FOR UPDATE lock or transferring sqlite_bytes on every SELECT.
ALTER TABLE custom_app_databases
  ADD COLUMN IF NOT EXISTS revision bigint NOT NULL DEFAULT 0;

-- +goose Down
ALTER TABLE custom_app_databases
  DROP COLUMN IF EXISTS revision;
