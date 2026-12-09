//! Encrypted media provider configs, workspace capability defaults, and
//! provider resolution.
//! Ported from `server/internal/media/service.go`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::{SecretBox, SecretsError};
use vesper_db::models::{MediaProviderConfig, WorkspaceMediaDefault};

use super::descriptor::{Descriptor, FieldOption, ResolvedConfig};
use super::errors::{ErrorKind, ProviderError, classify_error};
use super::provider::{
    Capability, ImageGenerator, MusicGenerator, Provider, SpeechGenerator, VideoGenerator,
};
use super::registry::{Entry, Registry};
use super::speech_quota::SpeechQuota;

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Non-secret view of a provider returned to Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderView {
    pub descriptor: Descriptor,
    pub enabled: bool,
    pub settings: HashMap<String, String>,
    pub secrets_set: HashMap<String, bool>,
    pub available: bool,
    pub unavailable_reason: String,
}

/// Summarizes every registered provider and active defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersSnapshot {
    pub providers: Vec<ProviderView>,
    pub defaults: HashMap<Capability, String>,
}

/// Reports whether a provider's [`Provider::check`] succeeded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub ok: bool,
    pub message: String,
    pub error_kind: Option<ErrorKind>,
}

/// Status of an image provider without decrypting secrets or making network calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageProviderStatus {
    pub model: String,
    pub available: bool,
    pub reason: String,
}

/// Error returned by provider resolution: either an [`AppError`] (bad input, DB,
/// missing `SECRETS_KEY`) or a [`ProviderError`] (unavailable / misconfigured).
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error(transparent)]
    App(#[from] AppError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

/// Manages encrypted media provider configs, workspace capability defaults, and
/// provider resolution.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Reuses [`vesper_db::secrets::Service`] for sealing/opening provider
    /// secrets with the workspace's [`SecretBox`].
    pub secrets: Option<vesper_db::secrets::Service>,
    pub registry: Option<Arc<Registry>>,
    /// When set, holds speech requests back while a workspace's provider is out
    /// of quota.
    pub speech_quota: Option<SpeechQuota>,
}

impl Service {
    pub fn new(
        pool: PgPool,
        secrets: Option<vesper_db::secrets::Service>,
        registry: Option<Arc<Registry>>,
    ) -> Self {
        Self {
            pool,
            secrets,
            registry,
            speech_quota: None,
        }
    }

    fn secret_box(&self) -> Option<&SecretBox> {
        self.secrets.as_ref().and_then(|s| s.secret_box())
    }

    /// Returns all registered providers with masked secret presence, effective
    /// non-secret settings, availability, and workspace defaults.
    pub async fn list_providers(&self, ws: Uuid) -> Result<ProvidersSnapshot, AppError> {
        let mut out = ProvidersSnapshot::default();
        let Some(registry) = &self.registry else {
            return Ok(out);
        };
        let rows = sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 ORDER BY provider_id",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;
        let by_id: HashMap<String, MediaProviderConfig> = rows
            .into_iter()
            .map(|r| (r.provider_id.clone(), r))
            .collect();

        let defs = sqlx::query_as::<_, WorkspaceMediaDefault>(
            "SELECT * FROM workspace_media_defaults WHERE workspace_id = $1 ORDER BY capability",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;
        for d in defs {
            if let Some(cap) = Capability::parse(&d.capability) {
                out.defaults.insert(cap, d.provider_id);
            }
        }

        let entries = registry.entries();
        out.providers = Vec::with_capacity(entries.len());
        for entry in entries {
            let row = by_id.get(&entry.descriptor.id);
            let (view, _) = self.build_view(ws, &entry, row, false)?;
            out.providers.push(view);
        }
        Ok(out)
    }

    /// Validates and saves settings and encrypted secret updates for
    /// `provider_id`. Untouched secret fields are preserved.
    pub async fn save_provider(
        &self,
        ws: Uuid,
        provider_id: &str,
        enabled: Option<bool>,
        settings: &HashMap<String, String>,
        secret_updates: &HashMap<String, String>,
    ) -> Result<ProviderView, AppError> {
        let Some(registry) = &self.registry else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        let Some(entry) = registry.lookup(provider_id) else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        if entry.descriptor.coming_soon {
            return Err(AppError::invalid(
                "provider_id",
                format!("{} is not installed yet", entry.descriptor.label),
            ));
        }

        let field_by_key: HashMap<&str, _> = entry
            .descriptor
            .fields
            .iter()
            .map(|f| (f.key.as_str(), f))
            .collect();

        let existing_row = sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 AND provider_id = $2",
        )
        .bind(ws)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let mut merged_settings = default_settings(&entry.descriptor);
        if let Some(ref row) = existing_row
            && let Ok(saved) =
                serde_json::from_value::<HashMap<String, String>>(row.settings_json.clone())
        {
            for (k, v) in saved {
                if field_by_key
                    .get(k.as_str())
                    .is_some_and(|f| f.kind != "secret")
                {
                    merged_settings.insert(k, v);
                }
            }
        }

        for (k, v) in settings {
            let Some(f) = field_by_key.get(k.as_str()) else {
                return Err(AppError::invalid(
                    "settings",
                    format!("unknown field \"{k}\" for {provider_id}"),
                ));
            };
            if f.kind == "secret" {
                return Err(AppError::invalid(
                    "settings",
                    format!("field \"{k}\" is a secret and must be passed in secrets"),
                ));
            }
            let val = v.trim();
            if (f.kind == "select" || f.kind == "segmented")
                && !val.is_empty()
                && !valid_option(&f.options, val)
            {
                return Err(AppError::invalid(
                    "settings",
                    format!("invalid option \"{val}\" for {k}"),
                ));
            }
            if val.is_empty() {
                if !f.default.is_empty() {
                    merged_settings.insert(k.clone(), f.default.clone());
                } else {
                    merged_settings.remove(k);
                }
            } else {
                merged_settings.insert(k.clone(), val.to_owned());
            }
        }

        let mut merged_secrets: HashMap<String, String> = HashMap::new();
        let need_decrypt = existing_row
            .as_ref()
            .and_then(|r| r.secret_ciphertext.as_ref())
            .is_some_and(|ct| !ct.is_empty());
        let mut has_new_secret = false;
        for (k, v) in secret_updates {
            let Some(f) = field_by_key.get(k.as_str()) else {
                return Err(AppError::invalid(
                    "secrets",
                    format!("unknown field \"{k}\" for {provider_id}"),
                ));
            };
            if f.kind != "secret" {
                return Err(AppError::invalid(
                    "secrets",
                    format!("field \"{k}\" is not a secret field"),
                ));
            }
            if !v.trim().is_empty() {
                has_new_secret = true;
            }
        }
        if (need_decrypt || has_new_secret) && self.secret_box().is_none() {
            return Err(AppError::NoSecretsKey(SecretsError::NoKey));
        }
        if need_decrypt
            && let Some(ref row) = existing_row
            && let (Some(nonce), Some(ct)) = (&row.secret_nonce, &row.secret_ciphertext)
        {
            let opened = self.open_secrets(ws, provider_id, nonce, ct)?;
            merged_secrets.extend(opened);
        }
        for (k, v) in secret_updates {
            let val = v.trim();
            if !val.is_empty() {
                merged_secrets.insert(k.clone(), val.to_owned());
            }
        }

        let is_enabled = enabled.unwrap_or_else(|| existing_row.as_ref().is_none_or(|r| r.enabled));
        let settings_json = serde_json::to_value(&merged_settings).map_err(AppError::internal)?;

        let (nonce, ciphertext) = if !merged_secrets.is_empty() {
            let (n, c) = self.seal_secrets(ws, provider_id, &merged_secrets)?;
            (Some(n), Some(c))
        } else {
            (None, None)
        };

        let saved_row = sqlx::query_as::<_, MediaProviderConfig>(
            "INSERT INTO media_provider_configs (workspace_id, provider_id, enabled, settings_json, secret_nonce, secret_ciphertext, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, now())
             ON CONFLICT (workspace_id, provider_id) DO UPDATE SET
               enabled = EXCLUDED.enabled,
               settings_json = EXCLUDED.settings_json,
               secret_nonce = EXCLUDED.secret_nonce,
               secret_ciphertext = EXCLUDED.secret_ciphertext,
               updated_at = now()
             RETURNING *",
        )
        .bind(ws)
        .bind(provider_id)
        .bind(is_enabled)
        .bind(settings_json)
        .bind(nonce)
        .bind(ciphertext)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (view, _) = self.build_view(ws, &entry, Some(&saved_row), false)?;

        // Auto-select as default for any capability it provides when none is set yet.
        if view.enabled && view.available {
            for cap in &entry.descriptor.capabilities {
                let existing_def = sqlx::query_scalar::<_, String>(
                    "SELECT provider_id FROM workspace_media_defaults WHERE workspace_id = $1 AND capability = $2",
                )
                .bind(ws)
                .bind(cap.as_str())
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                if existing_def.is_none() {
                    let _ = sqlx::query(
                        "INSERT INTO workspace_media_defaults (workspace_id, capability, provider_id, updated_at)
                         VALUES ($1, $2, $3, now())
                         ON CONFLICT (workspace_id, capability) DO UPDATE SET
                           provider_id = EXCLUDED.provider_id,
                           updated_at = now()",
                    )
                    .bind(ws)
                    .bind(cap.as_str())
                    .bind(provider_id)
                    .execute(&self.pool)
                    .await;
                }
            }
        }
        Ok(view)
    }

    /// Clears either one secret field or all stored secrets for `provider_id`.
    pub async fn clear_provider_secret(
        &self,
        ws: Uuid,
        provider_id: &str,
        field_key: &str,
    ) -> Result<(), AppError> {
        let Some(registry) = &self.registry else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        let Some(entry) = registry.lookup(provider_id) else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        let field_key = field_key.trim();
        if !field_key.is_empty() {
            let found = entry
                .descriptor
                .fields
                .iter()
                .any(|f| f.key == field_key && f.kind == "secret");
            if !found {
                return Err(AppError::invalid(
                    "field",
                    format!("unknown secret field \"{field_key}\" for {provider_id}"),
                ));
            }
        }

        if field_key.is_empty() {
            sqlx::query(
                "UPDATE media_provider_configs
                 SET secret_nonce = NULL, secret_ciphertext = NULL, updated_at = now()
                 WHERE workspace_id = $1 AND provider_id = $2",
            )
            .bind(ws)
            .bind(provider_id)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            return Ok(());
        }

        let row = sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 AND provider_id = $2",
        )
        .bind(ws)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let Some(row) = row else {
            return Ok(());
        };
        let (Some(nonce), Some(ct)) = (row.secret_nonce, row.secret_ciphertext) else {
            return Ok(());
        };
        if ct.is_empty() {
            return Ok(());
        }
        let mut secs = self.open_secrets(ws, provider_id, &nonce, &ct)?;
        secs.remove(field_key);
        if secs.is_empty() {
            sqlx::query(
                "UPDATE media_provider_configs
                 SET secret_nonce = NULL, secret_ciphertext = NULL, updated_at = now()
                 WHERE workspace_id = $1 AND provider_id = $2",
            )
            .bind(ws)
            .bind(provider_id)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            return Ok(());
        }
        let (new_nonce, new_ct) = self.seal_secrets(ws, provider_id, &secs)?;
        sqlx::query(
            "UPDATE media_provider_configs
             SET secret_nonce = $3, secret_ciphertext = $4, updated_at = now()
             WHERE workspace_id = $1 AND provider_id = $2",
        )
        .bind(ws)
        .bind(provider_id)
        .bind(new_nonce)
        .bind(new_ct)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    /// Validates credentials and connectivity for `provider_id`.
    pub async fn check_provider(
        &self,
        ws: Uuid,
        provider_id: &str,
    ) -> Result<CheckResult, AppError> {
        let Some(registry) = &self.registry else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        let Some(entry) = registry.lookup(provider_id) else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        if entry.descriptor.coming_soon {
            return Ok(CheckResult {
                ok: false,
                error_kind: Some(ErrorKind::Unavailable),
                message: format!("{} is not installed yet.", entry.descriptor.label),
            });
        }

        let row = sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 AND provider_id = $2",
        )
        .bind(ws)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (view, cfg) = self.build_view(ws, &entry, row.as_ref(), true)?;
        if !view.available {
            let msg = if view.unavailable_reason.is_empty() {
                format!("{} is not configured.", entry.descriptor.label)
            } else {
                view.unavailable_reason
            };
            return Ok(CheckResult {
                ok: false,
                error_kind: Some(ErrorKind::Unavailable),
                message: msg,
            });
        }
        let Some(factory) = &entry.new_provider else {
            return Ok(CheckResult {
                ok: false,
                error_kind: Some(ErrorKind::Unavailable),
                message: format!("{} is unavailable.", entry.descriptor.label),
            });
        };
        let prov = match factory(&cfg) {
            Ok(p) => p,
            Err(e) => {
                let (kind, msg) = classify_error(&e);
                return Ok(CheckResult {
                    ok: false,
                    error_kind: Some(kind),
                    message: msg,
                });
            }
        };
        match tokio::time::timeout(CHECK_TIMEOUT, prov.check()).await {
            Ok(Ok(())) => Ok(CheckResult {
                ok: true,
                error_kind: None,
                message: format!("{} reachable.", entry.descriptor.label),
            }),
            Ok(Err(e)) => {
                let (kind, msg) = classify_error(&e);
                Ok(CheckResult {
                    ok: false,
                    error_kind: Some(kind),
                    message: msg,
                })
            }
            Err(_) => Ok(CheckResult {
                ok: false,
                error_kind: Some(ErrorKind::Unavailable),
                message: format!("{} check timed out.", entry.descriptor.label),
            }),
        }
    }

    /// Persists the workspace's active provider for `capability` (or clears it
    /// when `provider_id` is empty).
    pub async fn set_default(
        &self,
        ws: Uuid,
        capability: Capability,
        provider_id: &str,
    ) -> Result<(), AppError> {
        let provider_id = provider_id.trim();
        if provider_id.is_empty() {
            sqlx::query(
                "DELETE FROM workspace_media_defaults WHERE workspace_id = $1 AND capability = $2",
            )
            .bind(ws)
            .bind(capability.as_str())
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            return Ok(());
        }
        let Some(registry) = &self.registry else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        let Some(entry) = registry.lookup(provider_id) else {
            return Err(AppError::invalid(
                "provider_id",
                format!("unknown media provider \"{provider_id}\""),
            ));
        };
        if entry.descriptor.coming_soon {
            return Err(AppError::invalid(
                "provider_id",
                format!("{} is not installed yet", entry.descriptor.label),
            ));
        }
        if !entry.descriptor.supports(capability) {
            return Err(AppError::invalid(
                "provider_id",
                format!("{} does not support {capability}", entry.descriptor.label),
            ));
        }
        sqlx::query(
            "INSERT INTO workspace_media_defaults (workspace_id, capability, provider_id, updated_at)
             VALUES ($1, $2, $3, now())
             ON CONFLICT (workspace_id, capability) DO UPDATE SET
               provider_id = EXCLUDED.provider_id,
               updated_at = now()",
        )
        .bind(ws)
        .bind(capability.as_str())
        .bind(provider_id)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    pub async fn resolve_music(
        &self,
        ws: Uuid,
        provider_id_override: &str,
    ) -> Result<(Arc<dyn MusicGenerator>, Descriptor), ResolveError> {
        let (prov, desc) = self
            .resolve_capability(
                ws,
                Capability::Music,
                provider_id_override,
                "does not support music generation",
                "No Music provider is configured. Add a Gemini API key in Settings → Workspace → Media providers.",
                |p| p.as_music().is_some(),
            )
            .await?;
        let generator = prov.as_music().ok_or_else(|| {
            ResolveError::Provider(ProviderError::unavailable(
                "provider does not implement MusicGenerator",
            ))
        })?;
        Ok((generator, desc))
    }

    pub async fn resolve_video(
        &self,
        ws: Uuid,
        provider_id_override: &str,
    ) -> Result<(Arc<dyn VideoGenerator>, Descriptor), ResolveError> {
        let (prov, desc) = self
            .resolve_capability(
                ws,
                Capability::Video,
                provider_id_override,
                "does not support video generation",
                "No Video provider is configured. Add a Gemini API key in Settings → Workspace → Media providers.",
                |p| p.as_video().is_some(),
            )
            .await?;
        let generator = prov.as_video().ok_or_else(|| {
            ResolveError::Provider(ProviderError::unavailable(
                "provider does not implement VideoGenerator",
            ))
        })?;
        Ok((generator, desc))
    }

    pub async fn resolve_speech(
        &self,
        ws: Uuid,
    ) -> Result<(Arc<dyn SpeechGenerator>, Descriptor), ResolveError> {
        let (prov, desc) = self
            .resolve_capability(
                ws,
                Capability::Tts,
                "",
                "does not support speech",
                "No Speech provider is configured. Add a Gemini API key in Settings → Workspace → Media providers.",
                |p| p.as_speech().is_some(),
            )
            .await?;
        let generator = prov.as_speech().ok_or_else(|| {
            ResolveError::Provider(ProviderError::unavailable(
                "provider does not implement SpeechGenerator",
            ))
        })?;
        let generator = match &self.speech_quota {
            Some(q) => q.wrap(format!("{ws}/{}", desc.id), generator),
            None => generator,
        };
        Ok((generator, desc))
    }

    pub async fn resolve_image(
        &self,
        ws: Uuid,
        provider_id_override: &str,
    ) -> Result<(Arc<dyn ImageGenerator>, Descriptor), ResolveError> {
        let (prov, desc) = self
            .resolve_capability(
                ws,
                Capability::Image,
                provider_id_override,
                "does not support image generation",
                "No Image provider is configured. Add a Gemini API key in Settings → Workspace → Media providers.",
                |p| p.as_image().is_some(),
            )
            .await?;
        let generator = prov.as_image().ok_or_else(|| {
            ResolveError::Provider(ProviderError::unavailable(
                "provider does not implement ImageGenerator",
            ))
        })?;
        Ok((generator, desc))
    }

    /// Reports whether `provider_id` is registered, enabled, and available for
    /// image generation without decrypting secrets or making network calls.
    pub async fn image_provider_status(&self, ws: Uuid, provider_id: &str) -> ImageProviderStatus {
        let Some(registry) = &self.registry else {
            return ImageProviderStatus {
                model: String::new(),
                available: false,
                reason: "isn't configured".to_owned(),
            };
        };
        let Some(entry) = registry.lookup(provider_id) else {
            return ImageProviderStatus {
                model: String::new(),
                available: false,
                reason: "isn't available".to_owned(),
            };
        };
        if entry.descriptor.coming_soon || !entry.descriptor.supports(Capability::Image) {
            return ImageProviderStatus {
                model: String::new(),
                available: false,
                reason: "isn't available".to_owned(),
            };
        }
        let row = match sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 AND provider_id = $2",
        )
        .bind(ws)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(r) => r,
            Err(_) => {
                return ImageProviderStatus {
                    model: String::new(),
                    available: false,
                    reason: "couldn't check configuration".to_owned(),
                };
            }
        };
        let Ok((view, _)) = self.build_view(ws, &entry, row.as_ref(), false) else {
            return ImageProviderStatus {
                model: String::new(),
                available: false,
                reason: "couldn't check configuration".to_owned(),
            };
        };
        let model = view
            .settings
            .get("image_model")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        if !view.enabled {
            return ImageProviderStatus {
                model,
                available: false,
                reason: "is disabled in Settings → Workspace → Media providers".to_owned(),
            };
        }
        if !view.available {
            let reason = if view.unavailable_reason.trim().is_empty() {
                "isn't configured".to_owned()
            } else {
                view.unavailable_reason.trim().to_owned()
            };
            return ImageProviderStatus {
                model,
                available: false,
                reason,
            };
        }
        ImageProviderStatus {
            model,
            available: true,
            reason: String::new(),
        }
    }

    async fn resolve_capability<F>(
        &self,
        ws: Uuid,
        cap: Capability,
        provider_id_override: &str,
        unsupported_suffix: &str,
        default_unavailable_msg: &str,
        matches: F,
    ) -> Result<(Arc<dyn Provider>, Descriptor), ResolveError>
    where
        F: Fn(Arc<dyn Provider>) -> bool,
    {
        let Some(registry) = &self.registry else {
            return Err(ResolveError::Provider(ProviderError::unavailable(
                default_unavailable_msg,
            )));
        };
        let rows = sqlx::query_as::<_, MediaProviderConfig>(
            "SELECT * FROM media_provider_configs WHERE workspace_id = $1 ORDER BY provider_id",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;
        let by_id: HashMap<String, MediaProviderConfig> = rows
            .into_iter()
            .map(|r| (r.provider_id.clone(), r))
            .collect();

        let override_id = provider_id_override.trim();
        let mut candidates: Vec<String> = Vec::new();
        if !override_id.is_empty() {
            let Some(entry) = registry.lookup(override_id) else {
                return Err(ResolveError::App(AppError::invalid(
                    "provider_id",
                    format!("unknown media provider \"{override_id}\""),
                )));
            };
            if entry.descriptor.coming_soon || !entry.descriptor.supports(cap) {
                return Err(ResolveError::App(AppError::invalid(
                    "provider_id",
                    format!("{} {unsupported_suffix}", entry.descriptor.label),
                )));
            }
            candidates.push(override_id.to_owned());
        } else {
            let def = sqlx::query_scalar::<_, String>(
                "SELECT provider_id FROM workspace_media_defaults WHERE workspace_id = $1 AND capability = $2",
            )
            .bind(ws)
            .bind(cap.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?;
            if let Some(pid) = def
                && !pid.is_empty()
            {
                candidates.push(pid);
            }
            for e in registry.entries() {
                if e.descriptor.coming_soon || !e.descriptor.supports(cap) {
                    continue;
                }
                if !candidates.contains(&e.descriptor.id) {
                    candidates.push(e.descriptor.id);
                }
            }
        }

        let mut last_unavailable_reason = String::new();
        for id in candidates {
            let Some(entry) = registry.lookup(&id) else {
                continue;
            };
            if entry.descriptor.coming_soon || !entry.descriptor.supports(cap) {
                continue;
            }
            let Some(factory) = &entry.new_provider else {
                continue;
            };
            let row = by_id.get(&id);
            let (view, cfg) = self.build_view(ws, &entry, row, true)?;
            if !view.enabled {
                last_unavailable_reason = format!(
                    "{} is disabled in Settings → Workspace → Media providers.",
                    entry.descriptor.label
                );
                continue;
            }
            if !view.available {
                last_unavailable_reason = view.unavailable_reason;
                continue;
            }
            let prov = factory(&cfg)?;
            if !matches(Arc::clone(&prov)) {
                continue;
            }
            return Ok((prov, entry.descriptor));
        }

        let msg = if !override_id.is_empty() && !last_unavailable_reason.is_empty() {
            last_unavailable_reason
        } else {
            default_unavailable_msg.to_owned()
        };
        Err(ResolveError::Provider(ProviderError::unavailable(msg)))
    }

    fn build_view(
        &self,
        ws: Uuid,
        entry: &Entry,
        row: Option<&MediaProviderConfig>,
        decrypt: bool,
    ) -> Result<(ProviderView, ResolvedConfig), AppError> {
        let mut settings = default_settings(&entry.descriptor);
        let mut secret_keys: HashMap<String, bool> = HashMap::new();
        let mut secret_map: HashMap<String, String> = HashMap::new();

        if let Some(row) = row {
            if let Ok(saved) =
                serde_json::from_value::<HashMap<String, String>>(row.settings_json.clone())
            {
                for (k, v) in saved {
                    if !v.is_empty() {
                        settings.insert(k, v);
                    }
                }
            }
            if let (Some(nonce), Some(ct)) = (&row.secret_nonce, &row.secret_ciphertext)
                && !ct.is_empty()
            {
                if self.secret_box().is_some() {
                    let opened = self.open_secrets(ws, &entry.descriptor.id, nonce, ct)?;
                    for (k, v) in opened {
                        if !v.is_empty() {
                            secret_keys.insert(k.clone(), true);
                            if decrypt {
                                secret_map.insert(k, v);
                            }
                        }
                    }
                } else if decrypt {
                    return Err(AppError::NoSecretsKey(SecretsError::NoKey));
                } else {
                    for f in &entry.descriptor.fields {
                        if f.kind == "secret" {
                            secret_keys.insert(f.key.clone(), true);
                        }
                    }
                }
            }
        }

        let mut avail_cfg = ResolvedConfig {
            settings: settings.clone(),
            secrets: HashMap::new(),
        };
        if decrypt {
            avail_cfg.secrets = secret_map.clone();
        } else {
            for (k, &is_set) in &secret_keys {
                if is_set {
                    avail_cfg.secrets.insert(k.clone(), "set".to_owned());
                }
            }
        }

        let mut available = !entry.descriptor.coming_soon;
        let mut reason = String::new();
        if let Some(check) = &entry.check_availability {
            let (ok, r) = check(&avail_cfg);
            available = ok;
            reason = r;
        }
        let has_ct = row
            .and_then(|r| r.secret_ciphertext.as_ref())
            .is_some_and(|c| !c.is_empty());
        if self.secret_box().is_none() && has_ct && !entry.descriptor.coming_soon {
            available = false;
            reason = "SECRETS_KEY is not configured on the API server.".to_owned();
        }

        let mut enabled = row.is_none_or(|r| r.enabled);
        if entry.descriptor.coming_soon {
            enabled = false;
        }

        Ok((
            ProviderView {
                descriptor: entry.descriptor.clone(),
                enabled,
                settings: settings.clone(),
                secrets_set: secret_keys,
                available,
                unavailable_reason: reason,
            },
            ResolvedConfig {
                settings,
                secrets: secret_map,
            },
        ))
    }

    fn seal_secrets(
        &self,
        ws: Uuid,
        provider_id: &str,
        values: &HashMap<String, String>,
    ) -> Result<(Vec<u8>, Vec<u8>), AppError> {
        let sbox = self
            .secret_box()
            .ok_or(AppError::NoSecretsKey(SecretsError::NoKey))?;
        let raw = serde_json::to_vec(values).map_err(AppError::internal)?;
        let sealed = sbox
            .seal(ws, &secret_scope(provider_id), &raw)
            .map_err(AppError::internal)?;
        Ok((sealed.nonce, sealed.ciphertext))
    }

    fn open_secrets(
        &self,
        ws: Uuid,
        provider_id: &str,
        nonce: &[u8],
        ct: &[u8],
    ) -> Result<HashMap<String, String>, AppError> {
        let sbox = self
            .secret_box()
            .ok_or(AppError::NoSecretsKey(SecretsError::NoKey))?;
        let raw = sbox
            .open(ws, &secret_scope(provider_id), nonce, ct)
            .map_err(AppError::internal)?;
        serde_json::from_slice::<HashMap<String, String>>(&raw).map_err(|e| {
            AppError::internal(format!(
                "media: corrupted secret payload for {provider_id}: {e}"
            ))
        })
    }
}

fn secret_scope(provider_id: &str) -> String {
    format!("media-provider:{provider_id}")
}

fn default_settings(desc: &Descriptor) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for f in &desc.fields {
        if f.kind != "secret" && !f.default.is_empty() {
            out.insert(f.key.clone(), f.default.clone());
        }
    }
    out
}

fn valid_option(opts: &[FieldOption], val: &str) -> bool {
    opts.iter().any(|o| o.value == val)
}
