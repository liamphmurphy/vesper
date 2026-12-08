-- Minimal schema for vesper-realtime's companion DB tests: the companion
-- tables as of migrations 00192, 00233 and 00236, with a stub users table.
-- Full-schema tests move to vesper-db's migrated test databases once the
-- crates are wired together.
CREATE TABLE users (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid()
);

CREATE TABLE companion_pairing_codes (
    code_hash  BYTEA PRIMARY KEY,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE companion_devices (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id      UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL DEFAULT 'ios',
    token_hash   BYTEA NOT NULL UNIQUE,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at   TIMESTAMPTZ
);

CREATE INDEX companion_devices_user_active_idx
    ON companion_devices (user_id, created_at DESC)
    WHERE revoked_at IS NULL;

ALTER TABLE companion_devices
    ADD COLUMN apns_token TEXT NOT NULL DEFAULT '',
    ADD COLUMN apns_environment TEXT NOT NULL DEFAULT 'production'
        CHECK (apns_environment IN ('production', 'sandbox')),
    ADD COLUMN apns_updated_at TIMESTAMPTZ;

ALTER TABLE companion_devices
    ADD COLUMN live_activity_start_token TEXT NOT NULL DEFAULT '',
    ADD COLUMN live_activity_start_updated_at TIMESTAMPTZ;
