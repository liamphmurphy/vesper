-- +goose Up
-- Direct Apple Push Notification service (APNs) delivery for paired iPhone companions.
-- Device push tokens live on companion_devices (machine-local; cleared automatically on revoke or 410 Gone).
ALTER TABLE companion_devices
    ADD COLUMN apns_token TEXT NOT NULL DEFAULT '',
    ADD COLUMN apns_environment TEXT NOT NULL DEFAULT 'production'
        CHECK (apns_environment IN ('production', 'sandbox')),
    ADD COLUMN apns_updated_at TIMESTAMPTZ;

CREATE INDEX companion_devices_apns_active_idx
    ON companion_devices (user_id)
    WHERE revoked_at IS NULL AND apns_token <> '';

-- Workspace-scoped APNs .p8 Auth Key configuration (private key sealed with SECRETS_KEY via secrets.Box).
CREATE TABLE apns_configs (
    workspace_id        UUID PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    team_id             TEXT NOT NULL,
    key_id              TEXT NOT NULL,
    bundle_id           TEXT NOT NULL DEFAULT 'com.liamphmurphy.vesper.companion',
    default_environment TEXT NOT NULL DEFAULT 'production'
        CHECK (default_environment IN ('production', 'sandbox')),
    enabled             BOOLEAN NOT NULL DEFAULT TRUE,
    nonce               BYTEA NOT NULL,
    ciphertext          BYTEA NOT NULL,
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- +goose Down
DROP TABLE IF EXISTS apns_configs;
DROP INDEX IF EXISTS companion_devices_apns_active_idx;
ALTER TABLE companion_devices
    DROP COLUMN IF EXISTS apns_updated_at,
    DROP COLUMN IF EXISTS apns_environment,
    DROP COLUMN IF EXISTS apns_token;
