//! Encrypted APNs .p8 credential storage, device push-token registrations,
//! and alert delivery through a pluggable notifier (port of
//! `server/internal/push/service.go`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::secrets::SecretBox;

use crate::companion::CompanionDevice;

use super::{
    ActionTarget, Alert, ApnsClient, BoxPushFuture, CATEGORY_INFO, DEFAULT_BUNDLE_ID, DeviceTarget,
    ENV_PRODUCTION, LiveActivityPush, PushError, parse_p8_private_key, validate_device_token,
    validate_environment,
};

pub(crate) const APNS_SECRET_SCOPE: &str = "apns_p8";

/// Object-safe push transport used by [`Service`] (backed by [`ApnsClient`] in
/// production or a fake in tests).
pub trait DynNotifier: Send + Sync {
    fn send_alert<'a>(&'a self, target: &'a DeviceTarget, alert: &'a Alert) -> BoxPushFuture<'a>;

    /// Whether this notifier supports ActivityKit `liveactivity` pushes.
    fn supports_live_activity(&self) -> bool {
        false
    }

    fn send_live_activity_push<'a>(
        &'a self,
        _target: &'a DeviceTarget,
        _push: &'a LiveActivityPush,
    ) -> BoxPushFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

impl DynNotifier for ApnsClient {
    fn send_alert<'a>(&'a self, target: &'a DeviceTarget, alert: &'a Alert) -> BoxPushFuture<'a> {
        Box::pin(ApnsClient::send(self, target, alert))
    }

    fn supports_live_activity(&self) -> bool {
        true
    }

    fn send_live_activity_push<'a>(
        &'a self,
        target: &'a DeviceTarget,
        push: &'a LiveActivityPush,
    ) -> BoxPushFuture<'a> {
        Box::pin(ApnsClient::send_live_activity(self, target, push))
    }
}

/// Safe, non-secret APNs configuration returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigView {
    pub configured: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub team_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_id: String,
    pub bundle_id: String,
    pub default_environment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    pub registered_devices: usize,
}

/// Write payload for configuring direct APNs delivery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigInput {
    #[serde(default)]
    pub team_id: String,
    #[serde(default)]
    pub key_id: String,
    #[serde(default)]
    pub bundle_id: String,
    #[serde(default)]
    pub default_environment: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub private_key_p8: String,
}

/// Outcome of sending a push notification to one companion device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryResult {
    pub device_id: Uuid,
    pub device_name: String,
    pub environment: String,
    pub sent: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, sqlx::FromRow)]
struct StoredApnsConfig {
    team_id: String,
    key_id: String,
    bundle_id: String,
    default_environment: String,
    enabled: bool,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
    updated_at: DateTime<Utc>,
}

struct CachedApnsClient {
    updated_at: DateTime<Utc>,
    default_environment: String,
    client: Arc<ApnsClient>,
}

/// Manages encrypted APNs .p8 credentials, device push-token registrations,
/// and alert/Live Activity delivery through a pluggable notifier.
pub struct Service {
    pub(crate) pool: PgPool,
    secret_box: Option<Arc<SecretBox>>,
    notifier_override: Option<Arc<dyn DynNotifier>>,
    /// Per-workspace cached [`ApnsClient`] keyed by `updated_at` so HTTP/2
    /// pools and 45-minute provider JWTs are reused across deliveries.
    cached_clients: Mutex<HashMap<Uuid, CachedApnsClient>>,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("has_secret_box", &self.secret_box.is_some())
            .field("has_notifier_override", &self.notifier_override.is_some())
            .finish_non_exhaustive()
    }
}

impl Service {
    pub fn new(pool: PgPool, secret_box: Option<Arc<SecretBox>>) -> Self {
        Self {
            pool,
            secret_box,
            notifier_override: None,
            cached_clients: Mutex::new(HashMap::new()),
        }
    }

    /// Replaces the live [`ApnsClient`] with a custom notifier (for tests or
    /// alternate transports).
    pub fn with_notifier_override(mut self, notifier: Arc<dyn DynNotifier>) -> Self {
        self.notifier_override = Some(notifier);
        self
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn load_raw_config(
        &self,
        workspace_id: Uuid,
    ) -> Result<Option<StoredApnsConfig>, PushError> {
        let row = sqlx::query_as::<_, StoredApnsConfig>(
            "SELECT team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at
             FROM apns_configs
             WHERE workspace_id = $1",
        )
        .bind(workspace_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    async fn list_pushable_devices(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<CompanionDevice>, PushError> {
        let rows = sqlx::query_as::<_, CompanionDevice>(
            "SELECT id, user_id, name, platform, token_hash, created_at, last_used_at, revoked_at,
                    apns_token, apns_environment, apns_updated_at,
                    live_activity_start_token, live_activity_start_updated_at
             FROM companion_devices
             WHERE user_id = $1 AND revoked_at IS NULL AND apns_token <> ''
             ORDER BY last_used_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Returns the workspace's APNs setup status without exposing the .p8 key.
    pub async fn get_config(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<ConfigView, PushError> {
        let devices = self.list_pushable_devices(user_id).await?;
        let mut view = ConfigView {
            configured: false,
            enabled: false,
            team_id: String::new(),
            key_id: String::new(),
            bundle_id: DEFAULT_BUNDLE_ID.to_owned(),
            default_environment: ENV_PRODUCTION.to_owned(),
            updated_at: None,
            registered_devices: devices.len(),
        };
        let Some(raw) = self.load_raw_config(workspace_id).await? else {
            return Ok(view);
        };
        view.configured = true;
        view.enabled = raw.enabled;
        view.team_id = raw.team_id;
        view.key_id = raw.key_id;
        view.bundle_id = raw.bundle_id;
        view.default_environment = raw.default_environment;
        view.updated_at = Some(raw.updated_at);
        Ok(view)
    }

    /// Validates and stores the workspace's APNs .p8 Auth Key encrypted with
    /// `SECRETS_KEY`.
    pub async fn save_config(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        input: ConfigInput,
    ) -> Result<ConfigView, PushError> {
        let Some(sbox) = self.secret_box.as_deref() else {
            return Err(PushError::Conflict(
                "SECRETS_KEY is not configured; cannot encrypt APNs private key".into(),
            ));
        };

        let team_id = input.team_id.trim().to_ascii_uppercase();
        if !is_apple_id10(&team_id) {
            return Err(PushError::invalid(
                "team_id",
                "team_id must be a 10-character Apple Team ID",
            ));
        }
        let key_id = input.key_id.trim().to_ascii_uppercase();
        if !is_apple_id10(&key_id) {
            return Err(PushError::invalid(
                "key_id",
                "key_id must be a 10-character APNs Key ID",
            ));
        }
        let mut bundle_id = input.bundle_id.trim().to_owned();
        if bundle_id.is_empty() {
            bundle_id = DEFAULT_BUNDLE_ID.to_owned();
        }
        if bundle_id.len() > 200
            || bundle_id
                .chars()
                .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
        {
            return Err(PushError::invalid("bundle_id", "invalid bundle_id"));
        }
        let default_env = validate_environment(&input.default_environment)
            .map_err(|e| PushError::invalid("default_environment", e.to_string()))?;
        let enabled = input.enabled.unwrap_or(true);

        let existing = self.load_raw_config(workspace_id).await?;
        let (nonce, ciphertext) = if !input.private_key_p8.trim().is_empty() {
            let trimmed_pem = input.private_key_p8.trim();
            parse_p8_private_key(trimmed_pem)
                .map_err(|e| PushError::invalid("private_key_p8", e.to_string()))?;
            let sealed = sbox
                .seal(workspace_id, APNS_SECRET_SCOPE, trimmed_pem.as_bytes())
                .map_err(|e| PushError::Secret(format!("seal APNs key: {e}")))?;
            (sealed.nonce, sealed.ciphertext)
        } else if let Some(prev) = existing {
            (prev.nonce, prev.ciphertext)
        } else {
            return Err(PushError::invalid(
                "private_key_p8",
                "private_key_p8 is required when configuring APNs",
            ));
        };

        sqlx::query(
            "INSERT INTO apns_configs
                (workspace_id, team_id, key_id, bundle_id, default_environment, enabled, nonce, ciphertext, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
             ON CONFLICT (workspace_id) DO UPDATE SET
                team_id = EXCLUDED.team_id,
                key_id = EXCLUDED.key_id,
                bundle_id = EXCLUDED.bundle_id,
                default_environment = EXCLUDED.default_environment,
                enabled = EXCLUDED.enabled,
                nonce = EXCLUDED.nonce,
                ciphertext = EXCLUDED.ciphertext,
                updated_at = now()",
        )
        .bind(workspace_id)
        .bind(&team_id)
        .bind(&key_id)
        .bind(&bundle_id)
        .bind(default_env)
        .bind(enabled)
        .bind(&nonce)
        .bind(&ciphertext)
        .execute(&self.pool)
        .await?;

        self.cached_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&workspace_id);

        self.get_config(workspace_id, user_id).await
    }

    /// Removes the workspace's stored APNs configuration and .p8 key.
    pub async fn delete_config(&self, workspace_id: Uuid) -> Result<(), PushError> {
        sqlx::query("DELETE FROM apns_configs WHERE workspace_id = $1")
            .bind(workspace_id)
            .execute(&self.pool)
            .await?;
        self.cached_clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&workspace_id);
        Ok(())
    }

    /// Stores a validated APNs device token on an active companion device.
    pub async fn register_device_token(
        &self,
        device_id: Uuid,
        raw_token: &str,
        raw_env: &str,
    ) -> Result<CompanionDevice, PushError> {
        let token = validate_device_token(raw_token)
            .map_err(|e| PushError::invalid("token", e.to_string()))?;
        let env = validate_environment(raw_env)
            .map_err(|e| PushError::invalid("environment", e.to_string()))?;
        let dev = sqlx::query_as::<_, CompanionDevice>(
            "UPDATE companion_devices
             SET apns_token = $2, apns_environment = $3, apns_updated_at = now()
             WHERE id = $1 AND revoked_at IS NULL
             RETURNING id, user_id, name, platform, token_hash, created_at, last_used_at, revoked_at,
                       apns_token, apns_environment, apns_updated_at,
                       live_activity_start_token, live_activity_start_updated_at",
        )
        .bind(device_id)
        .bind(&token)
        .bind(env)
        .fetch_optional(&self.pool)
        .await?;
        dev.ok_or(PushError::NotFound)
    }

    /// Removes the APNs token from a companion device.
    pub async fn clear_device_token(&self, device_id: Uuid) -> Result<(), PushError> {
        sqlx::query(
            "UPDATE companion_devices
             SET apns_token = '', apns_updated_at = NULL
             WHERE id = $1",
        )
        .bind(device_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn notifier_for(
        &self,
        workspace_id: Uuid,
    ) -> Result<(Arc<dyn DynNotifier>, String), PushError> {
        if let Some(over) = &self.notifier_override {
            return Ok((Arc::clone(over), ENV_PRODUCTION.to_owned()));
        }
        let Some(raw) = self.load_raw_config(workspace_id).await? else {
            return Err(PushError::NotConfigured);
        };
        if !raw.enabled {
            return Err(PushError::Disabled);
        }
        {
            let cache = self
                .cached_clients
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = cache.get(&workspace_id)
                && entry.updated_at == raw.updated_at
            {
                return Ok((
                    Arc::clone(&entry.client) as Arc<dyn DynNotifier>,
                    entry.default_environment.clone(),
                ));
            }
        }
        let Some(sbox) = self.secret_box.as_deref() else {
            return Err(PushError::Conflict(
                "SECRETS_KEY is not configured; cannot decrypt APNs private key".into(),
            ));
        };
        let pem_bytes = sbox
            .open(workspace_id, APNS_SECRET_SCOPE, &raw.nonce, &raw.ciphertext)
            .map_err(|e| PushError::Secret(e.to_string()))?;
        let pem_text = String::from_utf8(pem_bytes)
            .map_err(|e| PushError::Key(format!("decode .p8 PEM UTF-8: {e}")))?;
        let key = parse_p8_private_key(&pem_text)?;
        let client = Arc::new(ApnsClient::new(
            &raw.team_id,
            &raw.key_id,
            &raw.bundle_id,
            key,
        )?);
        {
            let mut cache = self
                .cached_clients
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                workspace_id,
                CachedApnsClient {
                    updated_at: raw.updated_at,
                    default_environment: raw.default_environment.clone(),
                    client: Arc::clone(&client),
                },
            );
        }
        Ok((client as Arc<dyn DynNotifier>, raw.default_environment))
    }

    /// Delivers an alert to all active paired companion devices for `user_id`
    /// that have registered an APNs token. Stale tokens (410 Gone /
    /// BadDeviceToken) are automatically cleared.
    pub async fn send_to_user(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        alert: &Alert,
    ) -> Result<Vec<DeliveryResult>, PushError> {
        let (notifier, default_env) = self.notifier_for(workspace_id).await?;
        let devices = self.list_pushable_devices(user_id).await?;
        let mut results = Vec::with_capacity(devices.len());
        for d in devices {
            let env = if d.apns_environment.is_empty() {
                default_env.clone()
            } else {
                d.apns_environment
            };
            let target = DeviceTarget {
                device_id: d.id,
                device_name: d.name.clone(),
                token: d.apns_token,
                environment: env.clone(),
            };
            let mut res = DeliveryResult {
                device_id: d.id,
                device_name: d.name.clone(),
                environment: env,
                sent: false,
                error: String::new(),
            };
            match notifier.send_alert(&target, alert).await {
                Ok(()) => {
                    res.sent = true;
                }
                Err(err) => {
                    res.error = err.to_string();
                    if err.is_unregistered() {
                        tracing::info!(
                            device_id = %d.id,
                            device_name = %d.name,
                            "clearing unregistered APNs token"
                        );
                        let _ = self.clear_device_token(d.id).await;
                    } else {
                        tracing::warn!(
                            device_id = %d.id,
                            error = %err,
                            "APNs send failed"
                        );
                    }
                }
            }
            results.push(res);
        }
        Ok(results)
    }

    /// Sends a verification notification to every registered iOS device for
    /// `user_id`.
    pub async fn send_test(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<DeliveryResult>, PushError> {
        let alert = Alert {
            id: format!("test:{}", Uuid::new_v4()),
            title: "Vesper Push Connected".into(),
            body: "Direct APNs notifications from your Mac are working.".into(),
            badge: -1,
            category: CATEGORY_INFO.into(),
            thread_id: String::new(),
            collapse_id: String::new(),
            target: ActionTarget {
                kind: "test".into(),
                href: "/inbox".into(),
                ..Default::default()
            },
            created_at: Some(Utc::now()),
        };
        self.send_to_user(workspace_id, user_id, &alert).await
    }
}

fn is_apple_id10(s: &str) -> bool {
    s.len() == 10
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}
