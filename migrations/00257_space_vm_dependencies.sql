-- +goose Up
-- Space-level microVM Nix package dependencies and chat approval proposals for
-- configuring or promoting packages to a Space.

ALTER TABLE chat_spaces
  ADD COLUMN vm_deps jsonb NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE vm_dependency_requests
  ADD COLUMN space_id uuid REFERENCES chat_spaces(id) ON DELETE SET NULL,
  ADD COLUMN remove_packages text[] NOT NULL DEFAULT '{}',
  ADD COLUMN replace_packages boolean NOT NULL DEFAULT false;

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT vm_dependency_requests_kind_check,
  ADD CONSTRAINT vm_dependency_requests_kind_check
    CHECK (kind IN ('nix_packages', 'capability', 'space_packages'));

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT vm_dependency_requests_decision_scope_check,
  ADD CONSTRAINT vm_dependency_requests_decision_scope_check
    CHECK (decision_scope IN ('', 'once', 'repo', 'space', 'always', 'chat', 'persona', 'auto', 'toolbox', 'deny'));

CREATE INDEX vm_dependency_requests_space
  ON vm_dependency_requests (space_id)
  WHERE space_id IS NOT NULL;

-- +goose Down
DROP INDEX IF EXISTS vm_dependency_requests_space;

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT IF EXISTS vm_dependency_requests_decision_scope_check,
  ADD CONSTRAINT vm_dependency_requests_decision_scope_check
    CHECK (decision_scope IN ('', 'once', 'repo', 'always', 'chat', 'persona', 'auto', 'toolbox', 'deny'));

ALTER TABLE vm_dependency_requests
  DROP CONSTRAINT IF EXISTS vm_dependency_requests_kind_check,
  ADD CONSTRAINT vm_dependency_requests_kind_check
    CHECK (kind IN ('nix_packages', 'capability'));

ALTER TABLE vm_dependency_requests
  DROP COLUMN IF EXISTS replace_packages,
  DROP COLUMN IF EXISTS remove_packages,
  DROP COLUMN IF EXISTS space_id;

ALTER TABLE chat_spaces
  DROP COLUMN IF EXISTS vm_deps;
