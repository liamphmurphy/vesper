-- name: CreateCompanionPairingCode :exec
INSERT INTO companion_pairing_codes (code_hash, expires_at) VALUES ($1, $2);

-- name: RedeemCompanionPairingCode :one
-- Deleting the row guarantees single-use even under concurrent redeems.
DELETE FROM companion_pairing_codes WHERE code_hash = $1 AND expires_at > now()
RETURNING code_hash;

-- name: DeleteExpiredCompanionPairingCodes :exec
DELETE FROM companion_pairing_codes WHERE expires_at <= now();

-- name: CreateCompanionDevice :one
INSERT INTO companion_devices (user_id, name, platform, token_hash)
VALUES ($1, $2, $3, $4)
RETURNING *;

-- name: GetActiveCompanionDeviceByTokenHash :one
SELECT * FROM companion_devices
WHERE token_hash = $1 AND revoked_at IS NULL;

-- name: TouchCompanionDevice :exec
UPDATE companion_devices SET last_used_at = now() WHERE id = $1;

-- name: ListActiveCompanionDevices :many
SELECT * FROM companion_devices
WHERE user_id = $1 AND revoked_at IS NULL
ORDER BY created_at DESC;

-- name: RevokeCompanionDevice :one
UPDATE companion_devices
SET revoked_at = now(),
    apns_token = '',
    apns_updated_at = NULL,
    live_activity_start_token = '',
    live_activity_start_updated_at = NULL
WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
RETURNING id;

-- name: UpdateCompanionDevicePushToken :one
UPDATE companion_devices
SET apns_token = $2, apns_environment = $3, apns_updated_at = now()
WHERE id = $1 AND revoked_at IS NULL
RETURNING *;

-- name: ClearCompanionDevicePushToken :exec
UPDATE companion_devices
SET apns_token = '', apns_updated_at = NULL
WHERE id = $1;

-- name: ListPushableCompanionDevices :many
SELECT * FROM companion_devices
WHERE user_id = $1 AND revoked_at IS NULL AND apns_token <> ''
ORDER BY last_used_at DESC;

-- name: UpdateCompanionDeviceLiveActivityStartToken :one
UPDATE companion_devices
SET live_activity_start_token = $2,
    apns_environment = $3,
    live_activity_start_updated_at = now()
WHERE id = $1 AND revoked_at IS NULL
RETURNING *;

-- name: ClearCompanionDeviceLiveActivityStartToken :exec
UPDATE companion_devices
SET live_activity_start_token = '', live_activity_start_updated_at = NULL
WHERE id = $1;

-- name: ListLiveActivityStartDevices :many
SELECT * FROM companion_devices
WHERE user_id = $1 AND revoked_at IS NULL AND live_activity_start_token <> ''
ORDER BY last_used_at DESC;

-- name: UpsertCompanionLiveActivityToken :one
INSERT INTO companion_live_activity_tokens (device_id, run_id, push_token, updated_at)
SELECT cd.id, r.id, sqlc.arg(push_token)::text, now()
FROM companion_devices cd
JOIN users u ON u.id = cd.user_id
JOIN runs r ON r.id = sqlc.arg(run_id)::uuid AND r.workspace_id = u.workspace_id
WHERE cd.id = sqlc.arg(device_id)::uuid AND cd.revoked_at IS NULL
ON CONFLICT (device_id, run_id) DO UPDATE SET
    push_token = EXCLUDED.push_token,
    updated_at = now()
RETURNING *;

-- name: DeleteCompanionLiveActivityToken :exec
DELETE FROM companion_live_activity_tokens
WHERE device_id = $1 AND run_id = $2;

-- name: DeleteCompanionLiveActivityTokensForDevice :exec
DELETE FROM companion_live_activity_tokens
WHERE device_id = $1;

-- name: DeleteCompanionLiveActivityTokensForRun :exec
DELETE FROM companion_live_activity_tokens
WHERE run_id = $1;

-- name: ListCompanionLiveActivityTokensForUserRun :many
SELECT t.device_id, t.run_id, t.push_token, t.updated_at, cd.name AS device_name, cd.apns_environment
FROM companion_live_activity_tokens t
JOIN companion_devices cd ON cd.id = t.device_id
WHERE cd.user_id = $1 AND cd.revoked_at IS NULL AND t.run_id = $2
ORDER BY t.updated_at DESC;

-- name: ListTrackedLiveActivityRunIDsForUser :many
SELECT DISTINCT t.run_id
FROM companion_live_activity_tokens t
JOIN companion_devices cd ON cd.id = t.device_id
WHERE cd.user_id = $1 AND cd.revoked_at IS NULL;
