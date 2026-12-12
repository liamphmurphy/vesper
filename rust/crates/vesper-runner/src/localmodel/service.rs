//! Workspace local-model providers, probing, routing and the fail-closed
//! local-only privacy locks, ported from `server/internal/localmodel/service.go`.
//!
//! Go queries these tables with inline SQL rather than sqlc, so the queries
//! stay here as methods on [`Service`].

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::{SecretBox, SecretsError};
use vesper_harness::gocompat::go_quote;
use vesper_harness::local::{
    APPLE_FOUNDATION_TOKEN_ENV, Client, DiscoveredModel, KIND_APPLE_FOUNDATION, KIND_MLX,
    KIND_OLLAMA, KIND_OPENAI_COMPAT, effective_api_key_with, error_message,
    validate_local_base_url,
};

use super::locality::{
    LocalModelLocality, MeshLocalModelOffer, classify_provider_locality,
    discover_mesh_local_models, validate_local_only_provider,
};

/// Whether `kind` is a supported provider kind (Go `ValidKind`).
pub fn valid_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_OLLAMA | KIND_MLX | KIND_OPENAI_COMPAT | KIND_APPLE_FOUNDATION
    )
}

/// A workspace-scoped local/offline LLM provider. The stored API key never
/// leaves the server: only `has_api_key` does.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Provider {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub has_api_key: bool,
    pub default_model: String,
    pub fast_model: String,
    pub deep_model: String,
    pub enabled: bool,
    pub auto_fallback: bool,
    pub background_tasks_local: bool,
    pub discovered_models: Vec<DiscoveredModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_status: String,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Provider {
    /// Classifies this provider as [`LocalModelLocality::Edge`] (on-device loopback /
    /// `apple_foundation`), [`LocalModelLocality::Mesh`] (private LAN / Tailscale), or `None`
    /// (remote public HTTPS endpoint).
    #[must_use]
    pub fn locality(&self) -> Option<LocalModelLocality> {
        classify_provider_locality(&self.kind, &self.base_url)
    }
}

/// Creates (no `id`) or replaces a provider. Unset flags take Go's
/// defaults: enabled, no auto-fallback, background tasks in the cloud.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpsertProviderInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    /// `None` keeps the stored key on update; `Some("")` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub fast_model: String,
    #[serde(default)]
    pub deep_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

/// A partial update: `None` fields keep the stored value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchProviderInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_tasks_local: Option<bool>,
}

/// A local model offered to the workspace model catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CatalogModel {
    pub provider_id: Uuid,
    pub provider_name: String,
    pub provider_kind: String,
    pub model_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub owned_by: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub context_window: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// A space or persona with `local_only` on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct PrivacyLockItem {
    pub id: Uuid,
    pub name: String,
    pub local_only: bool,
}

/// The spaces and personas currently locked to local models.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PrivacyLocks {
    pub spaces: Vec<PrivacyLockItem>,
    pub personas: Vec<PrivacyLockItem>,
}

/// A `local_model_providers` row as selected by `PROVIDER_COLUMNS`.
#[derive(sqlx::FromRow)]
struct ProviderRow {
    id: Uuid,
    workspace_id: Uuid,
    name: String,
    kind: String,
    base_url: String,
    api_key_enc: Option<Vec<u8>>,
    default_model: String,
    fast_model: String,
    deep_model: String,
    enabled: bool,
    auto_fallback: bool,
    background_tasks_local: bool,
    discovered_models_json: serde_json::Value,
    last_checked_at: Option<DateTime<Utc>>,
    last_status: String,
    last_error: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ProviderRow {
    /// The public provider and its sealed API key (empty when none).
    fn split(self) -> (Provider, Vec<u8>) {
        let enc = self.api_key_enc.unwrap_or_default();
        // Go ignores a malformed cache: the next probe rewrites it.
        let discovered =
            serde_json::from_value::<Option<Vec<DiscoveredModel>>>(self.discovered_models_json)
                .ok()
                .flatten()
                .unwrap_or_default();
        let p = Provider {
            id: self.id,
            workspace_id: self.workspace_id,
            name: self.name,
            kind: self.kind,
            base_url: self.base_url,
            has_api_key: !enc.is_empty(),
            default_model: self.default_model,
            fast_model: self.fast_model,
            deep_model: self.deep_model,
            enabled: self.enabled,
            auto_fallback: self.auto_fallback,
            background_tasks_local: self.background_tasks_local,
            discovered_models: discovered,
            last_checked_at: self.last_checked_at,
            last_status: self.last_status,
            last_error: self.last_error,
            created_at: self.created_at,
            updated_at: self.updated_at,
        };
        (p, enc)
    }
}

const PROVIDER_COLUMNS: &str = "
    id, workspace_id, name, kind, base_url, api_key_enc,
    default_model, fast_model, deep_model,
    enabled, auto_fallback, background_tasks_local,
    discovered_models_json, last_checked_at, last_status, last_error,
    created_at, updated_at";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn affected_or_not_found(rows: u64) -> Result<(), AppError> {
    if rows == 0 {
        Err(AppError::NotFound)
    } else {
        Ok(())
    }
}

fn api_key_scope(id: Uuid) -> String {
    format!("local_model_provider:{id}")
}

/// Manages local model providers, probing, routing and local-only locks.
#[derive(Clone, Debug)]
pub struct Service {
    pub pool: PgPool,
    /// Seals provider API keys; `None` (no `SECRETS_KEY`) refuses to store
    /// or read one, as Go's nil `Box` does.
    pub secret_box: Option<Arc<SecretBox>>,
    /// The client for probing; `None` uses the local client's default.
    pub http: Option<reqwest::Client>,
    /// The Apple FoundationModels bridge token; `None` reads
    /// `VESPER_APPLE_FOUNDATION_TOKEN` on each use, as Go does. Tests set it
    /// rather than mutating the process environment.
    pub apple_foundation_token: Option<String>,
}

impl Service {
    pub fn new(pool: PgPool) -> Service {
        Service {
            pool,
            secret_box: None,
            http: None,
            apple_foundation_token: None,
        }
    }

    fn client(&self) -> Client {
        Client::new(self.http.clone())
    }

    fn effective_api_key(&self, kind: &str, base_url: &str, configured: &str) -> String {
        let token = match &self.apple_foundation_token {
            Some(t) => t.clone(),
            None => std::env::var(APPLE_FOUNDATION_TOKEN_ENV).unwrap_or_default(),
        };
        effective_api_key_with(kind, base_url, configured, &token)
    }

    fn the_box(&self) -> Result<&SecretBox, AppError> {
        self.secret_box
            .as_deref()
            .ok_or_else(|| AppError::from(SecretsError::NoKey))
    }

    /// The stored `api_key_enc`: one length byte, the nonce, the ciphertext.
    fn seal_api_key(&self, ws: Uuid, id: Uuid, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        if key.is_empty() {
            return Ok(None);
        }
        let sealed = self
            .the_box()?
            .seal(ws, &api_key_scope(id), key.as_bytes())?;
        let nonce_len = u8::try_from(sealed.nonce.len())
            .map_err(|_| AppError::internal("localmodel: unexpected nonce length"))?;
        let mut buf = Vec::with_capacity(1 + sealed.nonce.len() + sealed.ciphertext.len());
        buf.push(nonce_len);
        buf.extend_from_slice(&sealed.nonce);
        buf.extend_from_slice(&sealed.ciphertext);
        Ok(Some(buf))
    }

    fn open_api_key(&self, ws: Uuid, id: Uuid, blob: &[u8]) -> Result<String, AppError> {
        let Some((&n, rest)) = blob.split_first() else {
            return Ok(String::new());
        };
        let the_box = self.the_box()?;
        let n = usize::from(n);
        if n == 0 || rest.len() < n {
            return Err(AppError::internal(
                "localmodel: corrupted api_key_enc payload",
            ));
        }
        let (nonce, ct) = rest.split_at(n);
        let pt = the_box.open(ws, &api_key_scope(id), nonce, ct)?;
        Ok(String::from_utf8_lossy(&pt).into_owned())
    }

    /// All providers configured in a workspace, oldest first.
    pub async fn list_providers(&self, ws: Uuid) -> Result<Vec<Provider>, AppError> {
        let rows: Vec<ProviderRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {PROVIDER_COLUMNS} FROM local_model_providers
             WHERE workspace_id = $1 ORDER BY created_at ASC, id ASC"
        )))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(|r| r.split().0).collect())
    }

    /// One provider by ID within a workspace.
    pub async fn get_provider(&self, ws: Uuid, id: Uuid) -> Result<Provider, AppError> {
        Ok(self.get_provider_with_key(ws, id).await?.0)
    }

    async fn get_provider_with_key(
        &self,
        ws: Uuid,
        id: Uuid,
    ) -> Result<(Provider, Vec<u8>), AppError> {
        let row: Option<ProviderRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {PROVIDER_COLUMNS} FROM local_model_providers
             WHERE workspace_id = $1 AND id = $2"
        )))
        .bind(ws)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(ProviderRow::split).ok_or(AppError::NotFound)
    }

    /// Creates a provider (no ID, or the nil UUID) or replaces an existing one.
    pub async fn upsert_provider(
        &self,
        ws: Uuid,
        input: UpsertProviderInput,
    ) -> Result<Provider, AppError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid("name", "is required"));
        }
        let kind = input.kind.trim();
        if !valid_kind(kind) {
            return Err(AppError::invalid(
                "kind",
                "must be one of ollama, mlx, openai_compat, apple_foundation",
            ));
        }
        let base_url = input.base_url.trim();
        if let Err(e) = validate_local_base_url(base_url) {
            return Err(AppError::invalid("base_url", error_message(&e)));
        }
        let enabled = input.enabled.unwrap_or(true);
        let auto_fallback = input.auto_fallback.unwrap_or(false);
        let bg_local = input.background_tasks_local.unwrap_or(false);
        let (default_model, fast_model, deep_model) = (
            input.default_model.trim(),
            input.fast_model.trim(),
            input.deep_model.trim(),
        );

        let existing = input.id.filter(|id| !id.is_nil());
        let Some(id) = existing else {
            let id = Uuid::now_v7();
            let enc = match input.api_key.as_deref() {
                Some(k) if !k.is_empty() => self.seal_api_key(ws, id, k)?,
                _ => None,
            };
            let row: ProviderRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "INSERT INTO local_model_providers (
                    id, workspace_id, name, kind, base_url, api_key_enc,
                    default_model, fast_model, deep_model,
                    enabled, auto_fallback, background_tasks_local
                ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
                RETURNING {PROVIDER_COLUMNS}"
            )))
            .bind(id)
            .bind(ws)
            .bind(name)
            .bind(kind)
            .bind(base_url)
            .bind(enc)
            .bind(default_model)
            .bind(fast_model)
            .bind(deep_model)
            .bind(enabled)
            .bind(auto_fallback)
            .bind(bg_local)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
            return Ok(row.split().0);
        };

        let (_, existing_enc) = self.get_provider_with_key(ws, id).await?;
        let enc = match input.api_key.as_deref() {
            None => (!existing_enc.is_empty()).then_some(existing_enc),
            Some("") => None,
            Some(k) => self.seal_api_key(ws, id, k)?,
        };
        let row: Option<ProviderRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE local_model_providers
             SET name = $3,
                 kind = $4,
                 base_url = $5,
                 api_key_enc = $6,
                 default_model = $7,
                 fast_model = $8,
                 deep_model = $9,
                 enabled = $10,
                 auto_fallback = $11,
                 background_tasks_local = $12,
                 updated_at = now()
             WHERE workspace_id = $1 AND id = $2
             RETURNING {PROVIDER_COLUMNS}"
        )))
        .bind(ws)
        .bind(id)
        .bind(name)
        .bind(kind)
        .bind(base_url)
        .bind(enc)
        .bind(default_model)
        .bind(fast_model)
        .bind(deep_model)
        .bind(enabled)
        .bind(auto_fallback)
        .bind(bg_local)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(|r| r.split().0).ok_or(AppError::NotFound)
    }

    /// Applies a partial update; an omitted `api_key` keeps the stored one.
    pub async fn patch_provider(
        &self,
        ws: Uuid,
        id: Uuid,
        input: PatchProviderInput,
    ) -> Result<Provider, AppError> {
        let (cur, _) = self.get_provider_with_key(ws, id).await?;
        let upsert = UpsertProviderInput {
            id: Some(id),
            name: input.name.unwrap_or(cur.name),
            kind: input.kind.unwrap_or(cur.kind),
            base_url: input.base_url.unwrap_or(cur.base_url),
            api_key: input.api_key,
            default_model: input.default_model.unwrap_or(cur.default_model),
            fast_model: input.fast_model.unwrap_or(cur.fast_model),
            deep_model: input.deep_model.unwrap_or(cur.deep_model),
            enabled: Some(input.enabled.unwrap_or(cur.enabled)),
            auto_fallback: Some(input.auto_fallback.unwrap_or(cur.auto_fallback)),
            background_tasks_local: Some(
                input
                    .background_tasks_local
                    .unwrap_or(cur.background_tasks_local),
            ),
        };
        self.upsert_provider(ws, upsert).await
    }

    /// Removes a provider from a workspace.
    pub async fn delete_provider(&self, ws: Uuid, id: Uuid) -> Result<(), AppError> {
        let res =
            sqlx::query("DELETE FROM local_model_providers WHERE workspace_id = $1 AND id = $2")
                .bind(ws)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(db)?;
        affected_or_not_found(res.rows_affected())
    }

    /// Checks connectivity, discovers models and caches the outcome on the
    /// row. A failed probe is a successful call: the error is stored in
    /// `last_error` for the settings screen.
    pub async fn probe_provider(&self, ws: Uuid, id: Uuid) -> Result<Provider, AppError> {
        let (p, enc) = self.get_provider_with_key(ws, id).await?;
        let stored = self.open_api_key(ws, id, &enc)?;
        let api_key = self.effective_api_key(&p.kind, &p.base_url, &stored);

        let probed = self
            .client()
            .discover_models(&p.base_url, &api_key, &CancellationToken::new())
            .await;
        let row: Option<ProviderRow> = match probed {
            Err(e) => sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "UPDATE local_model_providers
                 SET last_checked_at = now(),
                     last_status = 'error',
                     last_error = $3,
                     updated_at = now()
                 WHERE workspace_id = $1 AND id = $2
                 RETURNING {PROVIDER_COLUMNS}"
            )))
            .bind(ws)
            .bind(id)
            .bind(error_message(&e))
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?,
            Ok(models) => {
                let raw = serde_json::to_string(&models).map_err(AppError::internal)?;
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "UPDATE local_model_providers
                     SET discovered_models_json = $3::jsonb,
                         last_checked_at = now(),
                         last_status = 'ok',
                         last_error = '',
                         updated_at = now()
                     WHERE workspace_id = $1 AND id = $2
                     RETURNING {PROVIDER_COLUMNS}"
                )))
                .bind(ws)
                .bind(id)
                .bind(raw)
                .fetch_optional(&self.pool)
                .await
                .map_err(db)?
            }
        };
        row.map(|r| r.split().0).ok_or(AppError::NotFound)
    }

    /// Whether the session, its space or its persona has `local_only` on, and
    /// which one ("session", "space", "persona"). A session's space and
    /// persona, and a space's persona, fill in IDs the caller didn't pass; a
    /// nil UUID counts as not passed.
    pub async fn effective_local_only(
        &self,
        ws: Uuid,
        space_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), AppError> {
        let mut space_id = space_id.filter(|id| !id.is_nil());
        let mut persona_id = persona_id.filter(|id| !id.is_nil());

        if let Some(session_id) = session_id.filter(|id| !id.is_nil()) {
            let row: Option<(bool, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
                "SELECT local_only, space_id, persona_id
                 FROM chat_sessions WHERE workspace_id = $1 AND id = $2",
            )
            .bind(ws)
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
            if let Some((local, sess_space, sess_persona)) = row {
                if local {
                    return Ok((true, "session"));
                }
                space_id = space_id.or(sess_space);
                persona_id = persona_id.or(sess_persona);
            }
        }

        if let Some(space_id) = space_id.filter(|id| !id.is_nil()) {
            let row: Option<(bool, Option<Uuid>)> = sqlx::query_as(
                "SELECT local_only, persona_id
                 FROM chat_spaces WHERE workspace_id = $1 AND id = $2",
            )
            .bind(ws)
            .bind(space_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
            if let Some((local, space_persona)) = row {
                if local {
                    return Ok((true, "space"));
                }
                persona_id = persona_id.or(space_persona);
            }
        }

        if let Some(persona_id) = persona_id.filter(|id| !id.is_nil()) {
            let local: Option<bool> = sqlx::query_scalar(
                "SELECT local_only FROM personas WHERE workspace_id = $1 AND id = $2",
            )
            .bind(ws)
            .bind(persona_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
            if local == Some(true) {
                return Ok((true, "persona"));
            }
        }
        Ok((false, ""))
    }

    async fn set_local_only(
        &self,
        table: &str,
        ws: Uuid,
        id: Uuid,
        local_only: bool,
    ) -> Result<(), AppError> {
        let res = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET local_only = $3, updated_at = now()
             WHERE workspace_id = $1 AND id = $2"
        )))
        .bind(ws)
        .bind(id)
        .bind(local_only)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        affected_or_not_found(res.rows_affected())
    }

    /// Toggles the local-only lock on a space.
    pub async fn set_space_local_only(
        &self,
        ws: Uuid,
        space_id: Uuid,
        local_only: bool,
    ) -> Result<(), AppError> {
        self.set_local_only("chat_spaces", ws, space_id, local_only)
            .await
    }

    /// Toggles the local-only lock on a persona.
    pub async fn set_persona_local_only(
        &self,
        ws: Uuid,
        persona_id: Uuid,
        local_only: bool,
    ) -> Result<(), AppError> {
        self.set_local_only("personas", ws, persona_id, local_only)
            .await
    }

    /// Toggles the local-only lock on a chat session.
    pub async fn set_session_local_only(
        &self,
        ws: Uuid,
        session_id: Uuid,
        local_only: bool,
    ) -> Result<(), AppError> {
        self.set_local_only("chat_sessions", ws, session_id, local_only)
            .await
    }

    /// The spaces and personas with local-only on, each by name.
    pub async fn list_privacy_locks(&self, ws: Uuid) -> Result<PrivacyLocks, AppError> {
        let spaces = sqlx::query_as(
            "SELECT id, name, local_only FROM chat_spaces
             WHERE workspace_id = $1 AND local_only = true ORDER BY name ASC",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let personas = sqlx::query_as(
            "SELECT id, name, local_only FROM personas
             WHERE workspace_id = $1 AND local_only = true ORDER BY name ASC",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(PrivacyLocks { spaces, personas })
    }

    /// Fails closed: under any local-only lock in scope, every harness but
    /// "local" is a conflict.
    pub async fn validate_harness_for_scope(
        &self,
        ws: Uuid,
        harness: &str,
        space_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> Result<(), AppError> {
        let (locked, reason) = self
            .effective_local_only(ws, space_id, persona_id, session_id)
            .await?;
        if locked && harness.trim() != "local" {
            return Err(AppError::conflict(format!(
                "local-only privacy lock is active on {reason}: harness {} is not permitted; switch to a local model",
                go_quote(harness)
            )));
        }
        Ok(())
    }

    /// Picks an enabled provider and model for a tier ("fast", "deep",
    /// "default" or "") or an explicit model ID, returning the provider, the
    /// model and the bearer token to send. Go wraps `ErrNotFound` with a
    /// reason; [`AppError::NotFound`] carries none, so both reasons below
    /// read as "not found".
    pub async fn resolve_local_model(
        &self,
        ws: Uuid,
        tier: &str,
    ) -> Result<(Provider, String, String), AppError> {
        let rows: Vec<ProviderRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {PROVIDER_COLUMNS} FROM local_model_providers
             WHERE workspace_id = $1 AND enabled = true ORDER BY created_at ASC, id ASC"
        )))
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let enabled: Vec<(Provider, Vec<u8>)> = rows.into_iter().map(ProviderRow::split).collect();
        if enabled.is_empty() {
            // Go: "localmodel: no enabled local providers".
            return Err(AppError::NotFound);
        }

        let pick = |(p, enc): &(Provider, Vec<u8>), model: &str| {
            let stored = self.open_api_key(ws, p.id, enc)?;
            let key = self.effective_api_key(&p.kind, &p.base_url, &stored);
            Ok::<_, AppError>((p.clone(), model.to_string(), key))
        };
        let first_model = |p: &Provider| -> String {
            [&p.default_model, &p.fast_model, &p.deep_model]
                .into_iter()
                .find(|m| !m.is_empty())
                .cloned()
                .or_else(|| p.discovered_models.first().map(|m| m.id.clone()))
                .unwrap_or_default()
        };
        // The tier's own model on the first provider that sets one, else the
        // first provider with any model.
        let by_tier = |tier_model: fn(&Provider) -> &String| {
            if let Some(pk) = enabled.iter().find(|pk| !tier_model(&pk.0).is_empty()) {
                return Some(pick(pk, tier_model(&pk.0)));
            }
            enabled.iter().find_map(|pk| {
                let m = first_model(&pk.0);
                (!m.is_empty()).then(|| pick(pk, &m))
            })
        };

        let t = tier.trim();
        let found = match t.to_lowercase().as_str() {
            "fast" => by_tier(|p| &p.fast_model),
            "deep" => by_tier(|p| &p.deep_model),
            "" | "default" => by_tier(|p| &p.default_model),
            _ => {
                // An explicit model: prefer a provider that configures or
                // advertises it, else the first enabled provider.
                let pk = enabled
                    .iter()
                    .find(|(p, _)| {
                        p.default_model == t
                            || p.fast_model == t
                            || p.deep_model == t
                            || p.discovered_models.iter().any(|dm| dm.id == t)
                    })
                    .unwrap_or(&enabled[0]);
                Some(pick(pk, t))
            }
        };
        // Go: "localmodel: no model configured or discovered on enabled local providers".
        found.unwrap_or_else(|| Err(AppError::NotFound))
    }

    /// Every discovered and configured model across the workspace's enabled
    /// providers, discovered order first, tagged with the tiers it fills.
    pub async fn local_models_for_catalog(&self, ws: Uuid) -> Result<Vec<CatalogModel>, AppError> {
        let providers = self.list_providers(ws).await?;
        let mut out = Vec::new();
        for p in providers.into_iter().filter(|p| p.enabled) {
            let mut models: Vec<CatalogModel> = Vec::new();
            let mut index: HashMap<String, usize> = HashMap::new();
            let mut ensure = |models: &mut Vec<CatalogModel>, id: &str, owned_by: &str, cw: i64| {
                if let Some(&i) = index.get(id) {
                    let cm = &mut models[i];
                    if cm.owned_by.is_empty() {
                        cm.owned_by = owned_by.to_string();
                    }
                    if cm.context_window == 0 {
                        cm.context_window = cw;
                    }
                    return i;
                }
                index.insert(id.to_string(), models.len());
                models.push(CatalogModel {
                    provider_id: p.id,
                    provider_name: p.name.clone(),
                    provider_kind: p.kind.clone(),
                    model_id: id.to_string(),
                    owned_by: owned_by.to_string(),
                    context_window: cw,
                    tiers: Vec::new(),
                });
                models.len() - 1
            };
            for dm in &p.discovered_models {
                ensure(&mut models, &dm.id, &dm.owned_by, dm.context_window);
            }
            for (model, tier) in [
                (&p.default_model, "default"),
                (&p.fast_model, "fast"),
                (&p.deep_model, "deep"),
            ] {
                let model = model.trim();
                if model.is_empty() {
                    continue;
                }
                let i = ensure(&mut models, model, "", 0);
                let tiers = &mut models[i].tiers;
                if !tiers.iter().any(|t| t == tier) {
                    tiers.push(tier.to_string());
                }
            }
            out.extend(models);
        }
        Ok(out)
    }

    /// Discovers [`MeshLocalModelOffer`] endpoints advertised by enrolled compute nodes
    /// (`runner_nodes.capabilities` such as `inference:mlx` or
    /// `inference:ollama:qwen2.5-coder:32b`) in `ws`.
    pub async fn discover_mesh_local_models(
        &self,
        ws: Uuid,
    ) -> Result<Vec<MeshLocalModelOffer>, AppError> {
        let nodes = vesper_db::runner_nodes::list_workspace_runner_nodes(&self.pool, ws)
            .await
            .map_err(db)?;
        Ok(discover_mesh_local_models(&nodes, Utc::now()))
    }

    /// Enforces `effective_local_only` privacy locks against `provider`'s
    /// [`LocalModelLocality`], rejecting non-local cloud URLs and (unless
    /// `allow_mesh_on_private_tailnet` is `true`) non-loopback mesh providers.
    pub async fn validate_provider_for_scope(
        &self,
        ws: Uuid,
        provider: &Provider,
        allow_mesh_on_private_tailnet: bool,
        space_id: Option<Uuid>,
        persona_id: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> Result<Option<LocalModelLocality>, AppError> {
        let (locked, _) = self
            .effective_local_only(ws, space_id, persona_id, session_id)
            .await?;
        validate_local_only_provider(provider, locked, allow_mesh_on_private_tailnet)
    }
}
