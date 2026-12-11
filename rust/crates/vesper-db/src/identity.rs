//! Users, browser sign-in codes and browser sessions: the sqlc queries the Go
//! auth code uses (`server/internal/store/queries/identity.sql` and
//! `browser_sessions.sql`), for `auth.NewSignInCode`, `RedeemSignInCode`,
//! `NewSession`, `ValidSession`, `RevokeOtherSessions`, the owner sign-in
//! handlers (`httpapi/owner_signin.go`) and the startup sign-in link.
//!
//! Codes and tokens arrive already hashed (SHA-256, by the caller in
//! vesper-core); this crate stores and compares bytes and does no crypto.
//! Each query takes any Postgres executor (`&PgPool`, `&mut PgConnection`,
//! `&mut *tx`). sqlc's `:one` "no rows" is `Ok(None)` here.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `users` row (Go's `store.User`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub name: String,
    pub email: String,
    pub initials: String,
    pub role_title: String,
    pub avatar_color: Option<String>,
    pub password_hash: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub avatar_key: Option<String>,
    pub avatar_content_type: Option<String>,
    pub extra_emails: Vec<String>,
    pub login: Option<String>,
    pub password_set_at: Option<DateTime<Utc>>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub onboarded_at: Option<DateTime<Utc>>,
}

const USER_COLUMNS: &str = "id, workspace_id, name, email, initials, role_title, avatar_color, password_hash, \
     created_at, updated_at, avatar_key, avatar_content_type, extra_emails, login, password_set_at, \
     claimed_at, onboarded_at";

/// A `browser_sessions` row (Go's `store.BrowserSession`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BrowserSession {
    pub token_hash: Vec<u8>,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
}

/// GetLocalUser: the user every request acts as, the first one created.
pub async fn get_local_user<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<Option<User>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users ORDER BY created_at, id LIMIT 1"
    )))
    .fetch_optional(db)
    .await
}

/// GetUser: one user of a workspace.
pub async fn get_user<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {USER_COLUMNS} FROM users WHERE id = $1 AND workspace_id = $2"
    )))
    .bind(id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// CountWorkspaces (the seed's "is this a fresh install" check).
pub async fn count_workspaces<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM workspaces")
        .fetch_one(db)
        .await
}

/// CreateBrowserSignInCode.
pub async fn create_browser_sign_in_code<'e>(
    db: impl PgExecutor<'e>,
    code_hash: &[u8],
    expires_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO browser_sign_in_codes (code_hash, expires_at) VALUES ($1, $2)")
        .bind(code_hash)
        .bind(expires_at)
        .execute(db)
        .await
        .map(|_| ())
}

/// RedeemBrowserSignInCode: deletes an unexpired code, which is what makes
/// it single-use even under concurrent redeems. `None` for an unknown,
/// expired or already-spent code.
pub async fn redeem_browser_sign_in_code<'e>(
    db: impl PgExecutor<'e>,
    code_hash: &[u8],
) -> sqlx::Result<Option<Vec<u8>>> {
    sqlx::query_scalar("DELETE FROM browser_sign_in_codes WHERE code_hash = $1 AND expires_at > now() RETURNING code_hash")
        .bind(code_hash)
        .fetch_optional(db)
        .await
}

/// DeleteExpiredBrowserSignInCodes.
pub async fn delete_expired_browser_sign_in_codes<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM browser_sign_in_codes WHERE expires_at <= now()")
        .execute(db)
        .await
        .map(|_| ())
}

/// CreateBrowserSession.
pub async fn create_browser_session<'e>(
    db: impl PgExecutor<'e>,
    token_hash: &[u8],
    expires_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO browser_sessions (token_hash, expires_at) VALUES ($1, $2)")
        .bind(token_hash)
        .bind(expires_at)
        .execute(db)
        .await
        .map(|_| ())
}

/// GetBrowserSession: the session for `token_hash` if it hasn't expired.
pub async fn get_browser_session<'e>(
    db: impl PgExecutor<'e>,
    token_hash: &[u8],
) -> sqlx::Result<Option<BrowserSession>> {
    sqlx::query_as(
        "SELECT token_hash, expires_at, created_at, last_used_at FROM browser_sessions \
         WHERE token_hash = $1 AND expires_at > now()",
    )
    .bind(token_hash)
    .fetch_optional(db)
    .await
}

/// TouchBrowserSession: records use (Go's ValidSession calls it at most once
/// a minute per session, best-effort).
pub async fn touch_browser_session<'e>(
    db: impl PgExecutor<'e>,
    token_hash: &[u8],
) -> sqlx::Result<()> {
    sqlx::query("UPDATE browser_sessions SET last_used_at = now() WHERE token_hash = $1")
        .bind(token_hash)
        .execute(db)
        .await
        .map(|_| ())
}

/// CountBrowserSessions: unexpired sessions.
pub async fn count_browser_sessions<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM browser_sessions WHERE expires_at > now()")
        .fetch_one(db)
        .await
}

/// DeleteBrowserSessionsExcept: signs out every browser but `keep_token_hash`'s.
pub async fn delete_browser_sessions_except<'e>(
    db: impl PgExecutor<'e>,
    keep_token_hash: &[u8],
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM browser_sessions WHERE token_hash <> $1")
        .bind(keep_token_hash)
        .execute(db)
        .await
        .map(|_| ())
}

/// SetOwnerPassword: sets the owner's login and password. Unclaimed, anyone
/// may (first-run setup); claimed but passwordless, only a signed-in browser
/// may. Once a password is set it matches nothing (`None`):
/// [`change_owner_password`] changes it.
pub async fn set_owner_password<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    login: Option<&str>,
    password_hash: &str,
    signed_in: bool,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET login = $1, password_hash = $2, password_set_at = now(), claimed_at = coalesce(claimed_at, now()) \
         WHERE id = $3 AND password_set_at IS NULL AND (claimed_at IS NULL OR $4::bool) \
         RETURNING {USER_COLUMNS}"
    )))
    .bind(login)
    .bind(password_hash)
    .bind(id)
    .bind(signed_in)
    .fetch_optional(db)
    .await
}

/// ChangeOwnerPassword: replaces the login and password of an owner who
/// already has one (`None` if they don't).
pub async fn change_owner_password<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    login: Option<&str>,
    password_hash: &str,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE users SET login = $1, password_hash = $2, password_set_at = now() \
         WHERE id = $3 AND password_set_at IS NOT NULL \
         RETURNING {USER_COLUMNS}"
    )))
    .bind(login)
    .bind(password_hash)
    .bind(id)
    .fetch_optional(db)
    .await
}
