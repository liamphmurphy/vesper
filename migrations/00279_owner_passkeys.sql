-- +goose Up
-- Only public credentials and authenticator metadata survive a restart.
CREATE TABLE owner_passkeys (
    credential_id bytea PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    rp_id text NOT NULL,
    passkey jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz
);

-- +goose Down
DROP TABLE owner_passkeys;
