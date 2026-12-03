-- +goose Up
-- ActivityKit Live Activities & Dynamic Island push tokens for paired iPhone companions.
-- Both push-to-start tokens (per device) and per-run activity update tokens are machine-local
-- and cleared automatically on device revocation, run completion, or APNs 410 Gone.
ALTER TABLE companion_devices
    ADD COLUMN live_activity_start_token TEXT NOT NULL DEFAULT '',
    ADD COLUMN live_activity_start_updated_at TIMESTAMPTZ;

CREATE INDEX companion_devices_live_activity_start_idx
    ON companion_devices (user_id)
    WHERE revoked_at IS NULL AND live_activity_start_token <> '';

CREATE TABLE companion_live_activity_tokens (
    device_id   UUID NOT NULL REFERENCES companion_devices(id) ON DELETE CASCADE,
    run_id      UUID NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    push_token  TEXT NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (device_id, run_id)
);

CREATE INDEX companion_live_activity_tokens_run_idx
    ON companion_live_activity_tokens (run_id);

-- +goose Down
DROP TABLE IF EXISTS companion_live_activity_tokens;
DROP INDEX IF EXISTS companion_devices_live_activity_start_idx;
ALTER TABLE companion_devices
    DROP COLUMN IF EXISTS live_activity_start_updated_at,
    DROP COLUMN IF EXISTS live_activity_start_token;
