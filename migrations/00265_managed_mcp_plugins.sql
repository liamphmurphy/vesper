-- +goose Up
-- Managed MCP plugins (server_stdio + desktop_stdio) and persona-built MCP services
-- with content-hash-pinned versioned source bundles and Space bindings.

ALTER TABLE connectors
  ADD COLUMN kind text NOT NULL DEFAULT 'remote_http'
    CHECK (kind IN ('remote_http', 'server_stdio', 'desktop_stdio')),
  ADD COLUMN source_type text NOT NULL DEFAULT ''
    CHECK (source_type IN ('', 'nix_flake', 'npx_uvx', 'local_binary', 'custom_app', 'scripted_bundle')),
  ADD COLUMN launch_spec jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN space_ids uuid[],
  ADD COLUMN custom_app_id uuid REFERENCES custom_apps(id) ON DELETE CASCADE,
  ADD COLUMN bundle_version integer NOT NULL DEFAULT 0,
  ADD COLUMN bundle_sha256 text NOT NULL DEFAULT '',
  ADD COLUMN host_device_id text NOT NULL DEFAULT '',
  ADD COLUMN host_name text NOT NULL DEFAULT '';

CREATE UNIQUE INDEX connectors_custom_app_id_uniq
  ON connectors (custom_app_id)
  WHERE custom_app_id IS NOT NULL;

ALTER TABLE connector_proposals
  ADD COLUMN kind text NOT NULL DEFAULT 'remote_http'
    CHECK (kind IN ('remote_http', 'server_stdio', 'desktop_stdio')),
  ADD COLUMN source_type text NOT NULL DEFAULT ''
    CHECK (source_type IN ('', 'nix_flake', 'npx_uvx', 'local_binary', 'custom_app', 'scripted_bundle')),
  ADD COLUMN launch_spec jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN space_ids uuid[],
  ADD COLUMN proposal_kind text NOT NULL DEFAULT 'install'
    CHECK (proposal_kind IN ('install', 'update')),
  ADD COLUMN target_connector_id uuid REFERENCES connectors(id) ON DELETE SET NULL,
  ADD COLUMN bundle_files jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN bundle_sha256 text NOT NULL DEFAULT '',
  ADD COLUMN requested_capabilities jsonb NOT NULL DEFAULT '[]'::jsonb,
  ADD COLUMN diff_summary text NOT NULL DEFAULT '';

CREATE TABLE connector_bundles (
  id                     uuid PRIMARY KEY DEFAULT uuid_v7(),
  connector_id           uuid NOT NULL REFERENCES connectors(id) ON DELETE CASCADE,
  version                integer NOT NULL CHECK (version >= 1),
  sha256                 text NOT NULL,
  source_type            text NOT NULL DEFAULT 'scripted_bundle'
    CHECK (source_type IN ('nix_flake', 'npx_uvx', 'local_binary', 'custom_app', 'scripted_bundle')),
  launch_spec            jsonb NOT NULL DEFAULT '{}'::jsonb,
  files                  jsonb NOT NULL DEFAULT '{}'::jsonb,
  requested_capabilities jsonb NOT NULL DEFAULT '[]'::jsonb,
  approved_by            uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at             timestamptz NOT NULL DEFAULT now(),
  UNIQUE (connector_id, version)
);

CREATE INDEX connector_bundles_connector_ver_idx
  ON connector_bundles (connector_id, version DESC);

-- +goose Down
DROP INDEX IF EXISTS connector_bundles_connector_ver_idx;
DROP TABLE IF EXISTS connector_bundles;

ALTER TABLE connector_proposals
  DROP COLUMN IF EXISTS diff_summary,
  DROP COLUMN IF EXISTS requested_capabilities,
  DROP COLUMN IF EXISTS bundle_sha256,
  DROP COLUMN IF EXISTS bundle_files,
  DROP COLUMN IF EXISTS target_connector_id,
  DROP COLUMN IF EXISTS proposal_kind,
  DROP COLUMN IF EXISTS space_ids,
  DROP COLUMN IF EXISTS launch_spec,
  DROP COLUMN IF EXISTS source_type,
  DROP COLUMN IF EXISTS kind;

DROP INDEX IF EXISTS connectors_custom_app_id_uniq;

ALTER TABLE connectors
  DROP COLUMN IF EXISTS host_name,
  DROP COLUMN IF EXISTS host_device_id,
  DROP COLUMN IF EXISTS bundle_sha256,
  DROP COLUMN IF EXISTS bundle_version,
  DROP COLUMN IF EXISTS custom_app_id,
  DROP COLUMN IF EXISTS space_ids,
  DROP COLUMN IF EXISTS launch_spec,
  DROP COLUMN IF EXISTS source_type,
  DROP COLUMN IF EXISTS kind;
