-- +goose Up
-- Unified cloud & infrastructure Auth Profiles (AWS, GCP, Kubernetes, Generic)
-- and Space-level attachments for Persona MicroVMs and Unified Desktop VMs.
-- Long-lived secret material stays in `secrets` (SecretBox) or host-local CLI
-- configs; `auth_profiles` stores only non-secret metadata and policy.

CREATE TABLE auth_profiles (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name text NOT NULL,
    display_name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('aws', 'gcp', 'k8s', 'generic')),
    source text NOT NULL CHECK (source IN ('host_local', 'vault')),
    access_mode text NOT NULL DEFAULT 'read_only' CHECK (access_mode IN ('read_only', 'read_write')),
    config jsonb NOT NULL DEFAULT '{}'::jsonb,
    secret_id uuid REFERENCES secrets(id) ON DELETE SET NULL,
    egress_allow text[] NOT NULL DEFAULT '{}',
    discovered_from text,
    created_by_user_id uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, name)
);

CREATE INDEX auth_profiles_workspace_kind_idx
    ON auth_profiles (workspace_id, kind);

CREATE TABLE chat_space_auth_profiles (
    space_id uuid NOT NULL REFERENCES chat_spaces(id) ON DELETE CASCADE,
    auth_profile_id uuid NOT NULL REFERENCES auth_profiles(id) ON DELETE CASCADE,
    access_mode_override text CHECK (access_mode_override IS NULL OR access_mode_override IN ('read_only', 'read_write')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (space_id, auth_profile_id)
);

CREATE INDEX chat_space_auth_profiles_profile_idx
    ON chat_space_auth_profiles (auth_profile_id);

-- +goose Down
DROP INDEX IF EXISTS chat_space_auth_profiles_profile_idx;
DROP TABLE IF EXISTS chat_space_auth_profiles;
DROP INDEX IF EXISTS auth_profiles_workspace_kind_idx;
DROP TABLE IF EXISTS auth_profiles;
