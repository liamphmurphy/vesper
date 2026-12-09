//! Port of `server/internal/store/queries/chat_suggestions.sql`: conversation
//! starters for a person's empty chats, plus the narrow memory listing query
//! `engine/chat_suggestions.rs` reads for background context.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `NextChatSuggestionsDue` row (Go `store.NextChatSuggestionsDueRow`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct NextChatSuggestionsDueRow {
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub harness: String,
    pub model: String,
}

/// One person-owned memory entry read for conversation-starter context
/// (narrow equivalent of `memory.New(q).Find` with `ScopeOwn`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SuggestionMemoryRow {
    pub title: String,
    pub summary: String,
    pub r#type: String,
}

/// `NextChatSuggestionsDue` (`chat_suggestions.sql`): the most recently active
/// chat whose owner is due a new batch — it has gone quiet since their last
/// batch and nothing was attempted lately.
pub async fn next_chat_suggestions_due<'e>(
    db: impl PgExecutor<'e>,
    quiet_before: Option<DateTime<Utc>>,
    retry_before: DateTime<Utc>,
) -> sqlx::Result<Option<NextChatSuggestionsDueRow>> {
    sqlx::query_as(
        r#"SELECT c.workspace_id, c.created_by, c.harness, c.model
FROM chat_sessions c
LEFT JOIN chat_suggestions s ON s.workspace_id = c.workspace_id AND s.user_id = c.created_by
WHERE NOT c.hidden AND NOT c.archived AND NOT c.temporary
  AND c.last_message_at < $1
  AND (s.generated_at IS NULL OR c.last_message_at > s.generated_at)
  AND (s.attempted_at IS NULL OR s.attempted_at < $2)
ORDER BY c.last_message_at DESC
LIMIT 1"#,
    )
    .bind(quiet_before)
    .bind(retry_before)
    .fetch_optional(db)
    .await
}

/// `ClaimChatSuggestions` (`chat_suggestions.sql`): `None` when another runner
/// claimed this person since `retry_before`.
pub async fn claim_chat_suggestions<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    retry_before: DateTime<Utc>,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar(
        r#"INSERT INTO chat_suggestions (workspace_id, user_id, attempted_at)
VALUES ($1, $2, now())
ON CONFLICT (workspace_id, user_id) DO UPDATE SET attempted_at = now()
WHERE chat_suggestions.attempted_at < $3
RETURNING attempted_at"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(retry_before)
    .fetch_optional(db)
    .await
}

/// `SaveChatSuggestions` (`chat_suggestions.sql`): returns 0 rows when the
/// batch was cleared after this generation claimed it.
pub async fn save_chat_suggestions<'e>(
    db: impl PgExecutor<'e>,
    items: &Value,
    workspace_id: Uuid,
    user_id: Uuid,
    attempted_at: DateTime<Utc>,
) -> sqlx::Result<u64> {
    sqlx::query(
        r#"UPDATE chat_suggestions SET items = $1, generated_at = now()
WHERE workspace_id = $2 AND user_id = $3 AND attempted_at = $4"#,
    )
    .bind(items)
    .bind(workspace_id)
    .bind(user_id)
    .bind(attempted_at)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}

/// `GetChatSuggestions` (`chat_suggestions.sql`): old batches stop showing
/// after 14 days.
pub async fn get_chat_suggestions<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar(
        r#"SELECT items FROM chat_suggestions
WHERE workspace_id = $1 AND user_id = $2
  AND generated_at > now() - interval '14 days'"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// `ClearChatSuggestions` (`chat_suggestions.sql`): clears what is on screen,
/// discards any in-flight save, and lets the next sweep regenerate without
/// waiting out the retry window.
pub async fn clear_chat_suggestions<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"DELETE FROM chat_suggestions
WHERE workspace_id = $1 AND user_id = $2"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Lists up to `limit` live person-owned general memories (newest update
/// first), matching `memory.New(q).Find(ctx, Owner{ws, user}, Query{Limit})`.
pub async fn list_user_memories_for_suggestions<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    limit: i64,
) -> sqlx::Result<Vec<SuggestionMemoryRow>> {
    sqlx::query_as(
        r#"SELECT title, summary, type
FROM memories
WHERE workspace_id = $1 AND user_id = $2
  AND persona_id IS NULL
  AND space_id IS NULL
  AND superseded_by IS NULL
ORDER BY updated_at DESC, id DESC
LIMIT $3"#,
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}
