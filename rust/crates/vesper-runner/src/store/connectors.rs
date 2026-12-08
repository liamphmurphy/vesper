//! Port of the sqlc queries in `server/internal/store/queries/connectors.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

/// GetConnector.
pub async fn get_connector<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<Option<super::models::Connector>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, slug, url, auth_kind, status, last_error, last_checked_at, tools, cred_nonce, cred_ciphertext, oauth, oauth_state, revision, created_at, updated_at FROM connectors WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// HasPendingConnectorApproval.
pub async fn has_pending_connector_approval<'e>(
    db: impl sqlx::PgExecutor<'e>,
    chat_id: uuid::Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM connector_approvals WHERE chat_id = $1 AND state = 'pending')::bool",
    )
    .bind(chat_id)
    .fetch_one(db)
    .await
}

// @port:learning

// @port:media

// @port:chatmisc
