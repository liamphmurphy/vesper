-- +goose Up
-- Per-Space server-clamped resource & storage overrides (Desktop VM overlay
-- sizing, media/Space quotas, outbox/audio/bundle caps) and chat approval
-- proposals for updating them via `propose_space_resources`.

ALTER TABLE chat_spaces
  ADD COLUMN resource_overrides jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE vm_dependency_requests
  ADD COLUMN resource_overrides jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT vm_dependency_requests_kind_check,
  ADD CONSTRAINT vm_dependency_requests_kind_check
    CHECK (kind IN ('nix_packages', 'capability', 'space_packages', 'space_resources'));

-- +goose Down
DELETE FROM vm_dependency_requests WHERE kind = 'space_resources';

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT IF EXISTS vm_dependency_requests_kind_check,
  ADD CONSTRAINT vm_dependency_requests_kind_check
    CHECK (kind IN ('nix_packages', 'capability', 'space_packages'));

ALTER TABLE vm_dependency_requests
  DROP COLUMN IF EXISTS resource_overrides;

ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS resource_overrides;
