//! Read scoping for the runner CAS blob API (`/api/v1/runner-nodes/blobs/{sha256}`).
//!
//! The content-addressed store itself has no owner, so a caller may read a
//! digest only when something in the database ties it to the caller:
//!
//! - `runner_blob_grants` rows record digests uploaded under a run token
//!   (`run_id` set) or a run-less agent token (`run_id` NULL);
//! - chat attachments on the messages of a run (or of a node's leased turns)
//!   are listed by object key here, and the HTTP layer hashes them into
//!   digests through the blob store.

use sqlx::PgExecutor;
use uuid::Uuid;

/// A chat attachment's object key in the artifact bucket and its recorded size.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AttachmentBlobRef {
    pub blob_key: String,
    pub size_bytes: i64,
}

/// Records that `sha256` (lower-case hex) was uploaded within `workspace_id`,
/// under `run_id` when the uploader was a run token. Idempotent.
pub async fn record_blob_grant<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    run_id: Option<Uuid>,
    sha256: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO runner_blob_grants (workspace_id, run_id, sha256) \
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(workspace_id)
    .bind(run_id)
    .bind(sha256)
    .execute(db)
    .await?;
    Ok(())
}

/// Whether `sha256` was uploaded under `run_id` in `workspace_id`.
pub async fn run_has_blob_grant<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    run_id: Uuid,
    sha256: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM runner_blob_grants \
         WHERE run_id = $1 AND workspace_id = $2 AND sha256 = $3)",
    )
    .bind(run_id)
    .bind(workspace_id)
    .bind(sha256)
    .fetch_one(db)
    .await
}

/// Whether `sha256` was uploaded by any run or agent token of `workspace_id`.
pub async fn workspace_has_blob_grant<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    sha256: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM runner_blob_grants \
         WHERE workspace_id = $1 AND sha256 = $2)",
    )
    .bind(workspace_id)
    .bind(sha256)
    .fetch_one(db)
    .await
}

/// Attachments on the chat messages of `run_id` (by `run_id` or through one
/// of its turns) within `workspace_id`.
pub async fn run_attachment_blob_refs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    run_id: Uuid,
) -> sqlx::Result<Vec<AttachmentBlobRef>> {
    sqlx::query_as(
        "SELECT DISTINCT a.blob_key, a.size_bytes::int8 AS size_bytes \
         FROM chat_attachments a \
         JOIN chat_messages m ON m.id = a.message_id \
         WHERE a.workspace_id = $1 \
           AND (m.run_id = $2 \
                OR m.run_turn_id IN (SELECT t.id FROM run_turns t WHERE t.run_id = $2))",
    )
    .bind(workspace_id)
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// Attachments on the user messages that started any of `turn_ids` within
/// `workspace_id` (what the turn compiler ships as `attachment_digests`).
pub async fn turn_attachment_blob_refs<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    turn_ids: &[Uuid],
) -> sqlx::Result<Vec<AttachmentBlobRef>> {
    if turn_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT a.blob_key, a.size_bytes::int8 AS size_bytes \
         FROM chat_attachments a \
         JOIN chat_messages m ON m.id = a.message_id \
         WHERE a.workspace_id = $1 AND m.role = 'user' AND m.run_turn_id = ANY($2::uuid[])",
    )
    .bind(workspace_id)
    .bind(turn_ids)
    .fetch_all(db)
    .await
}
