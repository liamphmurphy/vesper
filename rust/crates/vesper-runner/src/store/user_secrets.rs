//! Port of the sqlc queries in `server/internal/store/queries/user_secrets.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

/// HasPendingUserSecretApproval.
pub async fn has_pending_user_secret_approval<'e>(
    db: impl sqlx::PgExecutor<'e>,
    chat_id: uuid::Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_secret_approvals WHERE chat_id = $1 AND state = 'pending')::bool",
    )
    .bind(chat_id)
    .fetch_one(db)
    .await
}

// @port:learning

// @port:media

// @port:chatmisc
