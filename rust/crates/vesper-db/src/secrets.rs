//! DB-backed workspace secret storage, ported from `server/internal/secrets/secrets.go`.
//!
//! Values are encrypted at rest via [`vesper_core::secrets::SecretBox`] using
//! byte-compatible AES-256-GCM AAD (`"<workspace>|workspace|<name>"`).

use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use regex::Regex;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::{SecretBox, SecretsError};

use crate::models::Secret;

#[allow(clippy::expect_used)]
static NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]*:[a-z0-9][a-z0-9-]*$").expect("static regex"));

/// Maps well-known secret names to the scope they back (Go `secrets.DefaultGrants`).
pub fn default_grant(name: &str) -> Option<&'static str> {
    match name {
        "git:pat" | "git:ssh" => Some("repo:write"),
        "db:staging" => Some("db:migrate"),
        "db:staging-readonly" => Some("db:read-staging"),
        "deploy:staging" => Some("deploy:staging"),
        _ => None,
    }
}

/// Input to [`Service::set`].
#[derive(Debug, Clone)]
pub struct SetInput {
    pub name: String,
    pub value: String,
    /// Empty string uses [`default_grant`] for the name, if any.
    pub grants_scope: String,
}

/// Metadata-only row returned by [`Service::list`].
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SecretSummary {
    pub id: Uuid,
    pub name: String,
    pub grants_scope: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// DB-backed workspace secret service (Go `secrets.Service`).
#[derive(Debug, Clone)]
pub struct Service {
    pool: PgPool,
    secret_box: Option<Arc<SecretBox>>,
}

impl Service {
    pub fn new(pool: PgPool, secret_box: Option<Arc<SecretBox>>) -> Self {
        Self { pool, secret_box }
    }

    /// Access the underlying [`SecretBox`] for tables that store their own ciphertext.
    pub fn secret_box(&self) -> Option<&SecretBox> {
        self.secret_box.as_deref()
    }

    fn require_box(&self) -> Result<&SecretBox, AppError> {
        self.secret_box
            .as_deref()
            .ok_or(AppError::NoSecretsKey(SecretsError::NoKey))
    }

    /// Creates or replaces a secret's value (Go `Service.Set`).
    pub async fn set(&self, ws: Uuid, by: Uuid, input: SetInput) -> Result<Secret, AppError> {
        let sbox = self.require_box()?;
        let name = input.name.trim().to_ascii_lowercase();
        if !NAME_RE.is_match(&name) {
            return Err(AppError::invalid(
                "name",
                "must look like kind:name, e.g. git:pat or harness:anthropic",
            ));
        }
        if input.value.is_empty() || input.value.len() > (16 << 10) {
            return Err(AppError::invalid("value", "must be 1 B–16 KB of text"));
        }
        let value = if name == "git:ssh" {
            normalize_ssh_key(&input.value)?
        } else {
            input.value
        };
        let grant_trimmed = input.grants_scope.trim();
        let grants_scope: Option<String> = if !grant_trimmed.is_empty() {
            Some(grant_trimmed.to_string())
        } else {
            default_grant(&name).map(ToString::to_string)
        };
        let sealed = sbox
            .seal(ws, &name, value.as_bytes())
            .map_err(AppError::internal)?;
        let id = Uuid::now_v7();
        sqlx::query_as::<_, Secret>(
            "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (workspace_id, name) DO UPDATE
             SET grants_scope = EXCLUDED.grants_scope, nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext,
                 created_by_user_id = EXCLUDED.created_by_user_id
             RETURNING id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id, created_at, updated_at, last_used_at",
        )
        .bind(id)
        .bind(ws)
        .bind(&name)
        .bind(grants_scope.as_deref())
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(by)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    /// Rewrites an existing secret's value while keeping its scope (Go `Service.Replace`).
    pub async fn replace<F>(&self, ws: Uuid, name: &str, update: F) -> Result<(), AppError>
    where
        F: FnOnce(&str) -> Option<String>,
    {
        let sbox = self.require_box()?;
        let row = self.find_row(ws, name).await?;
        let pt = sbox
            .open(ws, &row.name, &row.nonce, &row.ciphertext)
            .map_err(AppError::internal)?;
        let current = String::from_utf8(pt).map_err(AppError::internal)?;
        let Some(next) = update(&current) else {
            return Ok(());
        };
        let sealed = sbox
            .seal(ws, &row.name, next.as_bytes())
            .map_err(AppError::internal)?;
        sqlx::query(
            "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (workspace_id, name) DO UPDATE
             SET grants_scope = EXCLUDED.grants_scope, nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext,
                 created_by_user_id = EXCLUDED.created_by_user_id",
        )
        .bind(row.id)
        .bind(ws)
        .bind(&row.name)
        .bind(row.grants_scope.as_deref())
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .bind(row.created_by_user_id)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    /// Decrypts a secret for server-side use and updates `last_used_at` (Go `Service.Reveal`).
    pub async fn reveal(&self, ws: Uuid, name: &str) -> Result<String, AppError> {
        let sbox = self.require_box()?;
        let row = self.find_row(ws, name).await?;
        let pt = sbox
            .open(ws, &row.name, &row.nonce, &row.ciphertext)
            .map_err(AppError::internal)?;
        let text = String::from_utf8(pt).map_err(AppError::internal)?;
        let _ = sqlx::query("UPDATE secrets SET last_used_at = now() WHERE id = $1")
            .bind(row.id)
            .execute(&self.pool)
            .await;
        Ok(text)
    }

    /// Lists secret metadata (never ciphertexts) for a workspace.
    pub async fn list(&self, ws: Uuid) -> Result<Vec<SecretSummary>, AppError> {
        sqlx::query_as::<_, SecretSummary>(
            "SELECT id, name, grants_scope, created_at, updated_at, last_used_at
             FROM secrets
             WHERE workspace_id = $1
             ORDER BY name",
        )
        .bind(ws)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    /// Deletes a secret by id, returning whether a row was removed.
    pub async fn delete(&self, ws: Uuid, id: Uuid) -> Result<bool, AppError> {
        let res = sqlx::query("DELETE FROM secrets WHERE id = $1 AND workspace_id = $2")
            .bind(id)
            .bind(ws)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(res.rows_affected() > 0)
    }

    /// Reports whether a secret of this name exists without decrypting it.
    pub async fn exists(&self, ws: Uuid, name: &str) -> Result<bool, AppError> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM secrets WHERE workspace_id = $1 AND name = $2)::bool",
        )
        .bind(ws)
        .bind(name)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    async fn find_row(&self, ws: Uuid, name: &str) -> Result<Secret, AppError> {
        sqlx::query_as::<_, Secret>(
            "SELECT id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id, created_at, updated_at, last_used_at
             FROM secrets
             WHERE workspace_id = $1 AND name = $2
             LIMIT 1",
        )
        .bind(ws)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)
    }
}

/// Normalizes line endings and validates that a pasted `git:ssh` value is an
/// unencrypted PEM/OpenSSH private key block.
fn normalize_ssh_key(raw: &str) -> Result<String, AppError> {
    let normalized = format!("{}\n", raw.replace("\r\n", "\n").trim());
    let has_begin = normalized
        .lines()
        .next()
        .is_some_and(|l| l.starts_with("-----BEGIN ") && l.ends_with("PRIVATE KEY-----"));
    let has_end = normalized
        .lines()
        .last()
        .is_some_and(|l| l.starts_with("-----END ") && l.ends_with("PRIVATE KEY-----"));
    if !has_begin || !has_end || normalized.lines().count() < 3 {
        return Err(AppError::invalid(
            "value",
            "must be a complete SSH private key with its original line breaks, including BEGIN/END lines; public keys are not accepted",
        ));
    }
    if normalized.contains("ENCRYPTED") {
        return Err(AppError::invalid(
            "value",
            "passphrase-protected SSH keys are not supported by unattended runs; use a key without a passphrase",
        ));
    }
    Ok(normalized)
}
