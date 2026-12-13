//! Queries on the user secrets tables, called by the runs and runner modules.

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
