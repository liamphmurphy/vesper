-- +goose Up
ALTER TABLE repository_push_policies
  ADD COLUMN IF NOT EXISTS allow_host_mac_sandbox boolean NOT NULL DEFAULT true;

-- +goose Down
ALTER TABLE repository_push_policies
  DROP COLUMN IF EXISTS allow_host_mac_sandbox;
