//! Postgres queries for `auth_profiles` and `chat_space_auth_profiles`.

use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;
use vesper_db::models::AuthProfile;

#[derive(Debug, Clone)]
pub struct CreateAuthProfileParams {
    pub workspace_id: Uuid,
    pub name: String,
    pub display_name: String,
    pub kind: String,
    pub source: String,
    pub access_mode: String,
    pub config: serde_json::Value,
    pub secret_id: Option<Uuid>,
    pub egress_allow: Vec<String>,
    pub discovered_from: Option<String>,
    pub created_by_user_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct UpdateAuthProfileParams {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub display_name: String,
    pub access_mode: String,
    pub config: serde_json::Value,
    pub secret_id: Option<Uuid>,
    pub egress_allow: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SpaceAuthProfileInput {
    pub auth_profile_id: Uuid,
    pub access_mode_override: Option<String>,
}

/// Joined attachment row returned for `GET /api/v1/chat-spaces/{id}/auth-profiles`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SpaceAuthProfileRow {
    pub space_id: Uuid,
    pub auth_profile_id: Uuid,
    pub access_mode_override: Option<String>,
    pub attached_at: DateTime<Utc>,
    pub name: String,
    pub display_name: String,
    pub kind: String,
    pub source: String,
    pub access_mode: String,
    pub config: serde_json::Value,
    pub secret_id: Option<Uuid>,
    pub egress_allow: Vec<String>,
    pub discovered_from: Option<String>,
}

pub async fn list_auth_profiles<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<AuthProfile>> {
    sqlx::query_as::<_, AuthProfile>(
        "SELECT id, workspace_id, name, display_name, kind, source, access_mode, config,
                secret_id, egress_allow, discovered_from, created_by_user_id, created_at, updated_at
           FROM auth_profiles
          WHERE workspace_id = $1
          ORDER BY kind ASC, name ASC",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

pub async fn get_auth_profile<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<AuthProfile>> {
    sqlx::query_as::<_, AuthProfile>(
        "SELECT id, workspace_id, name, display_name, kind, source, access_mode, config,
                secret_id, egress_allow, discovered_from, created_by_user_id, created_at, updated_at
           FROM auth_profiles
          WHERE workspace_id = $1 AND id = $2",
    )
    .bind(workspace_id)
    .bind(id)
    .fetch_optional(db)
    .await
}

pub async fn get_auth_profile_by_name<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    name: &str,
) -> sqlx::Result<Option<AuthProfile>> {
    sqlx::query_as::<_, AuthProfile>(
        "SELECT id, workspace_id, name, display_name, kind, source, access_mode, config,
                secret_id, egress_allow, discovered_from, created_by_user_id, created_at, updated_at
           FROM auth_profiles
          WHERE workspace_id = $1 AND name = $2",
    )
    .bind(workspace_id)
    .bind(name)
    .fetch_optional(db)
    .await
}

pub async fn create_auth_profile<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateAuthProfileParams,
) -> sqlx::Result<AuthProfile> {
    sqlx::query_as::<_, AuthProfile>(
        "INSERT INTO auth_profiles (
            workspace_id, name, display_name, kind, source, access_mode,
            config, secret_id, egress_allow, discovered_from, created_by_user_id
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         RETURNING id, workspace_id, name, display_name, kind, source, access_mode, config,
                   secret_id, egress_allow, discovered_from, created_by_user_id, created_at, updated_at",
    )
    .bind(p.workspace_id)
    .bind(&p.name)
    .bind(&p.display_name)
    .bind(&p.kind)
    .bind(&p.source)
    .bind(&p.access_mode)
    .bind(&p.config)
    .bind(p.secret_id)
    .bind(&p.egress_allow)
    .bind(p.discovered_from.as_deref())
    .bind(p.created_by_user_id)
    .fetch_one(db)
    .await
}

pub async fn update_auth_profile<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateAuthProfileParams,
) -> sqlx::Result<Option<AuthProfile>> {
    sqlx::query_as::<_, AuthProfile>(
        "UPDATE auth_profiles
            SET name = $3,
                display_name = $4,
                access_mode = $5,
                config = $6,
                secret_id = $7,
                egress_allow = $8,
                updated_at = now()
          WHERE workspace_id = $1 AND id = $2
         RETURNING id, workspace_id, name, display_name, kind, source, access_mode, config,
                   secret_id, egress_allow, discovered_from, created_by_user_id, created_at, updated_at",
    )
    .bind(p.workspace_id)
    .bind(p.id)
    .bind(&p.name)
    .bind(&p.display_name)
    .bind(&p.access_mode)
    .bind(&p.config)
    .bind(p.secret_id)
    .bind(&p.egress_allow)
    .fetch_optional(db)
    .await
}

pub async fn delete_auth_profile<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    id: Uuid,
) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM auth_profiles WHERE workspace_id = $1 AND id = $2")
        .bind(workspace_id)
        .bind(id)
        .execute(db)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn list_space_auth_profiles<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Vec<SpaceAuthProfileRow>> {
    sqlx::query_as::<_, SpaceAuthProfileRow>(
        "SELECT csap.space_id,
                csap.auth_profile_id,
                csap.access_mode_override,
                csap.created_at AS attached_at,
                ap.name,
                ap.display_name,
                ap.kind,
                ap.source,
                ap.access_mode,
                ap.config,
                ap.secret_id,
                ap.egress_allow,
                ap.discovered_from
           FROM chat_space_auth_profiles csap
           JOIN auth_profiles ap ON ap.id = csap.auth_profile_id
          WHERE csap.space_id = $1
          ORDER BY ap.kind ASC, ap.name ASC",
    )
    .bind(space_id)
    .fetch_all(db)
    .await
}

/// Replaces all Auth Profile attachments on `space_id` atomically, verifying
/// every referenced profile belongs to `workspace_id`.
pub async fn replace_space_auth_profiles(
    pool: &PgPool,
    workspace_id: Uuid,
    space_id: Uuid,
    items: &[SpaceAuthProfileInput],
) -> Result<Vec<SpaceAuthProfileRow>, ReplaceSpaceAuthProfilesError> {
    let mut tx = pool.begin().await?;

    if !items.is_empty() {
        let ids: Vec<Uuid> = items.iter().map(|i| i.auth_profile_id).collect();
        let existing: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM auth_profiles WHERE workspace_id = $1 AND id = ANY($2)",
        )
        .bind(workspace_id)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        for id in &ids {
            if !existing.contains(id) {
                return Err(ReplaceSpaceAuthProfilesError::ProfileNotFound(*id));
            }
        }
    }

    sqlx::query("DELETE FROM chat_space_auth_profiles WHERE space_id = $1")
        .bind(space_id)
        .execute(&mut *tx)
        .await?;

    for item in items {
        sqlx::query(
            "INSERT INTO chat_space_auth_profiles (space_id, auth_profile_id, access_mode_override)
             VALUES ($1, $2, $3)
             ON CONFLICT (space_id, auth_profile_id)
             DO UPDATE SET access_mode_override = EXCLUDED.access_mode_override",
        )
        .bind(space_id)
        .bind(item.auth_profile_id)
        .bind(item.access_mode_override.as_deref())
        .execute(&mut *tx)
        .await?;
    }

    let rows = list_space_auth_profiles(&mut *tx, space_id).await?;
    tx.commit().await?;
    Ok(rows)
}

#[derive(Debug, thiserror::Error)]
pub enum ReplaceSpaceAuthProfilesError {
    #[error("auth profile {0} not found in workspace")]
    ProfileNotFound(Uuid),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}
