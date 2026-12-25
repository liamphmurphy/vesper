//! Pairing codes and revocable device bearer tokens.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use rand::TryRng;
use rand::rngs::{SysError, SysRng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// Marks one-time companion pairing codes.
pub const PAIRING_CODE_PREFIX: &str = "vcp_";
/// Marks long-lived companion device bearer tokens.
pub const DEVICE_TOKEN_PREFIX: &str = "vcd_";
/// How long a QR pairing code stays valid.
pub const PAIRING_CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// The mDNS service type advertised by Vesper on LAN.
pub const BONJOUR_SERVICE_TYPE: &str = "_vesper._tcp";

#[derive(Debug, thiserror::Error)]
pub enum CompanionError {
    /// Unknown, used, or expired pairing code.
    #[error("companion: invalid or expired pairing code")]
    BadPairingCode,
    #[error("companion: random source: {0}")]
    Random(#[from] SysError),
    #[error("companion: encode pairing payload: {0}")]
    Encode(#[from] serde_json::Error),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A `companion_devices` row.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CompanionDevice {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub platform: String,
    pub token_hash: Vec<u8>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub apns_token: String,
    pub apns_environment: String,
    pub apns_updated_at: Option<DateTime<Utc>>,
    pub live_activity_start_token: String,
    pub live_activity_start_updated_at: Option<DateTime<Utc>>,
}

/// The JSON encoded inside the QR pairing URI. Empty host lists serialize as `[]`,
/// never `null`.
///
/// A payload names one of two routes: the desktop app's TLS listener (`port`,
/// `cert_sha256` and the LAN/Tailscale hosts, pinned by the phone), or a
/// standalone server's public HTTPS `server_url`, which the phone verifies with
/// the system trust store instead of a pin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPayload {
    #[serde(rename = "v")]
    pub version: i64,
    pub name: String,
    pub port: i64,
    pub cert_sha256: String,
    pub code: String,
    pub lan_hosts: Vec<String>,
    pub tailscale_hosts: Vec<String>,
    pub bonjour_service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server_url: String,
}

/// Builds a compact `vesper-pair://v1?data=<base64url(json)>` URI for a QR code.
pub fn encode_pairing_uri(payload: &PairingPayload) -> Result<String, CompanionError> {
    let mut p = payload.clone();
    if p.version == 0 {
        p.version = 1;
    }
    let raw = crate::to_go_json(&p)?;
    Ok(format!(
        "vesper-pair://v1?data={}",
        URL_SAFE_NO_PAD.encode(raw)
    ))
}

fn hash_secret(s: &str) -> Vec<u8> {
    Sha256::digest(s.as_bytes()).to_vec()
}

fn random_prefixed(prefix: &str) -> Result<String, CompanionError> {
    let mut buf = [0_u8; 32];
    SysRng.try_fill_bytes(&mut buf)?;
    Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(buf)))
}

/// Mints a single-use pairing code; returns the plaintext code and its expiry.
pub async fn new_pairing_code(pool: &PgPool) -> Result<(String, DateTime<Utc>), CompanionError> {
    sqlx::query("DELETE FROM companion_pairing_codes WHERE expires_at <= now()")
        .execute(pool)
        .await?;
    let code = random_prefixed(PAIRING_CODE_PREFIX)?;
    let ttl = chrono::Duration::from_std(PAIRING_CODE_TTL).unwrap_or(chrono::Duration::minutes(5));
    let expires_at = Utc::now() + ttl;
    sqlx::query("INSERT INTO companion_pairing_codes (code_hash, expires_at) VALUES ($1, $2)")
        .bind(hash_secret(&code))
        .bind(expires_at)
        .execute(pool)
        .await?;
    Ok((code, expires_at))
}

/// Reports whether `platform` grants full desktop owner scope to a paired `vcd_` token.
pub fn is_owner_device_platform(platform: &str) -> bool {
    let trimmed = platform.trim();
    trimmed.eq_ignore_ascii_case("macos-owner") || trimmed.eq_ignore_ascii_case("desktop-owner")
}

/// Clamps unauthenticated mobile QR pairing platforms so `POST /api/v1/companion/pair`
/// can never escalate into `"macos-owner"`, `"desktop-owner"`, `"cli"`, or `"tui"`.
pub fn sanitize_companion_qr_platform(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ipados" => "ipados",
        "watchos" => "watchos",
        _ => "ios",
    }
}

/// Consumes a pairing code and issues a revocable device token.
pub async fn redeem_pairing_code(
    pool: &PgPool,
    user_id: Uuid,
    code: &str,
    device_name: &str,
    platform: &str,
) -> Result<(CompanionDevice, String), CompanionError> {
    let code = code.trim();
    if !code.starts_with(PAIRING_CODE_PREFIX) {
        return Err(CompanionError::BadPairingCode);
    }
    // Deleting the row guarantees single use even under concurrent redeems.
    let redeemed: Option<(Vec<u8>,)> = sqlx::query_as(
        "DELETE FROM companion_pairing_codes WHERE code_hash = $1 AND expires_at > now() RETURNING code_hash",
    )
    .bind(hash_secret(code))
    .fetch_optional(pool)
    .await?;
    if redeemed.is_none() {
        return Err(CompanionError::BadPairingCode);
    }
    mint_device_token(
        pool,
        user_id,
        device_name,
        sanitize_companion_qr_platform(platform),
    )
    .await
}

/// Creates a revocable companion/CLI device row and returns its plaintext `vcd_` token.
pub async fn mint_device_token(
    pool: &PgPool,
    user_id: Uuid,
    device_name: &str,
    platform: &str,
) -> Result<(CompanionDevice, String), CompanionError> {
    let mut device_name = device_name.trim();
    if device_name.is_empty() {
        device_name = "iPhone";
    }
    let device_name = crate::truncate_bytes(device_name, 80);
    let mut platform = platform.trim().to_lowercase();
    if platform.is_empty() {
        platform = "ios".into();
    }
    let token = random_prefixed(DEVICE_TOKEN_PREFIX)?;
    let dev: CompanionDevice = sqlx::query_as(
        "INSERT INTO companion_devices (user_id, name, platform, token_hash) VALUES ($1, $2, $3, $4) RETURNING *",
    )
    .bind(user_id)
    .bind(device_name)
    .bind(platform)
    .bind(hash_secret(&token))
    .fetch_one(pool)
    .await?;
    Ok((dev, token))
}

/// Resolves `token` to its active (non-revoked) device, throttling
/// `last_used_at` updates to once per minute. `Ok(None)` means not a valid token.
pub async fn authenticate_device_token(
    pool: &PgPool,
    token: &str,
) -> Result<Option<CompanionDevice>, sqlx::Error> {
    if !token.starts_with(DEVICE_TOKEN_PREFIX) {
        return Ok(None);
    }
    let dev: Option<CompanionDevice> = sqlx::query_as(
        "SELECT * FROM companion_devices WHERE token_hash = $1 AND revoked_at IS NULL",
    )
    .bind(hash_secret(token))
    .fetch_optional(pool)
    .await?;
    let Some(dev) = dev else { return Ok(None) };
    if Utc::now() - dev.last_used_at > chrono::Duration::minutes(1) {
        // Best effort: a failed touch doesn't fail authentication.
        let _ = sqlx::query("UPDATE companion_devices SET last_used_at = now() WHERE id = $1")
            .bind(dev.id)
            .execute(pool)
            .await;
    }
    Ok(Some(dev))
}

/// Reports whether `token` belongs to an active companion device.
pub async fn valid_device_token(pool: &PgPool, token: &str) -> Result<bool, sqlx::Error> {
    Ok(authenticate_device_token(pool, token).await?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Executor;

    #[test]
    fn encode_pairing_uri_round_trips() {
        let want = PairingPayload {
            version: 1,
            name: "MacBook Pro".into(),
            port: 8443,
            cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            code: "vcp_testcode".into(),
            lan_hosts: vec!["192.168.1.42".into()],
            tailscale_hosts: vec!["macbook.tailnet.ts.net".into(), "100.64.0.10".into()],
            bonjour_service: BONJOUR_SERVICE_TYPE.into(),
            server_url: String::new(),
        };
        let uri = encode_pairing_uri(&want).unwrap();
        let data = uri
            .strip_prefix("vesper-pair://v1?data=")
            .expect("scheme/host");
        let raw = URL_SAFE_NO_PAD.decode(data).unwrap();
        // Golden: the expected JSON for the same struct.
        assert_eq!(
            std::str::from_utf8(&raw).unwrap(),
            r#"{"v":1,"name":"MacBook Pro","port":8443,"cert_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","code":"vcp_testcode","lan_hosts":["192.168.1.42"],"tailscale_hosts":["macbook.tailnet.ts.net","100.64.0.10"],"bonjour_service":"_vesper._tcp"}"#
        );
        let got: PairingPayload = serde_json::from_slice(&raw).unwrap();
        assert_eq!(got, want);
    }

    #[test]
    fn encode_pairing_uri_carries_server_url_only_when_set() {
        let want = PairingPayload {
            version: 1,
            name: "vesper.tailnet.ts.net".into(),
            code: "vcp_testcode".into(),
            server_url: "https://vesper.tailnet.ts.net".into(),
            ..PairingPayload::default()
        };
        let uri = encode_pairing_uri(&want).unwrap();
        let raw = URL_SAFE_NO_PAD
            .decode(uri.trim_start_matches("vesper-pair://v1?data="))
            .unwrap();
        let json = std::str::from_utf8(&raw).unwrap();
        assert!(
            json.ends_with(r#""server_url":"https://vesper.tailnet.ts.net"}"#),
            "{json}"
        );
        assert_eq!(
            serde_json::from_slice::<PairingPayload>(&raw).unwrap(),
            want
        );

        // Older phones read a listener payload; it must not grow the key.
        let listener = encode_pairing_uri(&PairingPayload::default()).unwrap();
        let raw = URL_SAFE_NO_PAD
            .decode(listener.trim_start_matches("vesper-pair://v1?data="))
            .unwrap();
        assert!(!std::str::from_utf8(&raw).unwrap().contains("server_url"));
    }

    #[test]
    fn encode_pairing_uri_defaults_version() {
        let uri = encode_pairing_uri(&PairingPayload::default()).unwrap();
        let raw = URL_SAFE_NO_PAD
            .decode(uri.trim_start_matches("vesper-pair://v1?data="))
            .unwrap();
        assert!(raw.starts_with(br#"{"v":1,"#));
    }

    #[test]
    fn secrets_are_prefixed_and_hashed() {
        let code = random_prefixed(PAIRING_CODE_PREFIX).unwrap();
        assert!(code.starts_with("vcp_"));
        assert_eq!(code.len(), 4 + 43);
        assert_eq!(hash_secret("abc").len(), 32);
        assert_eq!(hash_secret("abc")[..4], [0xba, 0x78, 0x16, 0xbf]);
    }

    #[test]
    fn owner_platform_and_qr_platform_clamping() {
        assert!(is_owner_device_platform("macos-owner"));
        assert!(is_owner_device_platform("  MACOS-OWNER "));
        assert!(is_owner_device_platform("desktop-owner"));
        assert!(is_owner_device_platform("Desktop-Owner"));
        for non_owner in ["", "macos", "ios", "ipados", "watchos", "cli", "tui"] {
            assert!(!is_owner_device_platform(non_owner), "{non_owner}");
        }

        assert_eq!(sanitize_companion_qr_platform("ipados"), "ipados");
        assert_eq!(sanitize_companion_qr_platform("  iPadOS "), "ipados");
        assert_eq!(sanitize_companion_qr_platform("watchos"), "watchos");
        assert_eq!(sanitize_companion_qr_platform("WATCHOS"), "watchos");
        for clamped in [
            "",
            "ios",
            "macos",
            "macos-owner",
            "desktop-owner",
            "cli",
            "tui",
        ] {
            assert_eq!(sanitize_companion_qr_platform(clamped), "ios", "{clamped}");
        }
    }

    #[tokio::test]
    async fn pairing_lifecycle_and_revocation() {
        let Some(db) = crate::testdb::new().await else {
            return;
        };
        db.pool
            .execute(include_str!("../../tests/fixtures/companion_schema.sql"))
            .await
            .unwrap();
        let (user_id,): (Uuid,) = sqlx::query_as("INSERT INTO users DEFAULT VALUES RETURNING id")
            .fetch_one(&db.pool)
            .await
            .unwrap();

        let (code, expires) = new_pairing_code(&db.pool).await.unwrap();
        assert!(expires > Utc::now());
        let (dev, token) = redeem_pairing_code(&db.pool, user_id, &code, "Liam's iPhone", "ios")
            .await
            .unwrap();
        assert_eq!(dev.name, "Liam's iPhone");
        assert_eq!(dev.platform, "ios");
        assert!(token.starts_with(DEVICE_TOKEN_PREFIX));

        // QR pairing must clamp privilege-escalation platform strings to "ios".
        let (code_clamp, _) = new_pairing_code(&db.pool).await.unwrap();
        let (clamped_dev, _) =
            redeem_pairing_code(&db.pool, user_id, &code_clamp, "Spoofed", "macos-owner")
                .await
                .unwrap();
        assert_eq!(clamped_dev.platform, "ios");

        // Reusing the same code must fail.
        assert!(matches!(
            redeem_pairing_code(&db.pool, user_id, &code, "Replay", "ios").await,
            Err(CompanionError::BadPairingCode)
        ));
        assert!(matches!(
            redeem_pairing_code(&db.pool, user_id, "nope", "x", "ios").await,
            Err(CompanionError::BadPairingCode)
        ));

        assert!(valid_device_token(&db.pool, &token).await.unwrap());
        assert!(!valid_device_token(&db.pool, "vcd_unknown").await.unwrap());
        assert!(!valid_device_token(&db.pool, "bogus").await.unwrap());

        // Defaults and name clipping.
        let (d2, _) = mint_device_token(&db.pool, user_id, "  ", " MacOS ")
            .await
            .unwrap();
        assert_eq!(
            (d2.name.as_str(), d2.platform.as_str()),
            ("iPhone", "macos")
        );
        let (d3, _) = mint_device_token(&db.pool, user_id, &"n".repeat(100), "")
            .await
            .unwrap();
        assert_eq!((d3.name.len(), d3.platform.as_str()), (80, "ios"));

        // Stale last_used_at gets touched on authentication.
        sqlx::query("UPDATE companion_devices SET last_used_at = now() - interval '2 minutes' WHERE id = $1")
            .bind(dev.id)
            .execute(&db.pool)
            .await
            .unwrap();
        let authed = authenticate_device_token(&db.pool, &token)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(authed.id, dev.id);
        let (age,): (f64,) = sqlx::query_as(
            "SELECT extract(epoch FROM now() - last_used_at)::float8 FROM companion_devices WHERE id = $1",
        )
        .bind(dev.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert!(age < 30.0, "last_used_at not touched: {age}");

        // Revocation (store.RevokeCompanionDevice).
        sqlx::query(
            "UPDATE companion_devices SET revoked_at = now(), apns_token = '', apns_updated_at = NULL, \
             live_activity_start_token = '', live_activity_start_updated_at = NULL \
             WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL RETURNING id",
        )
        .bind(dev.id)
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(!valid_device_token(&db.pool, &token).await.unwrap());

        // Expired codes are refused.
        let (expired, _) = new_pairing_code(&db.pool).await.unwrap();
        sqlx::query("UPDATE companion_pairing_codes SET expires_at = now() - interval '1 second'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(matches!(
            redeem_pairing_code(&db.pool, user_id, &expired, "x", "ios").await,
            Err(CompanionError::BadPairingCode)
        ));
        db.drop_db().await;
    }
}
