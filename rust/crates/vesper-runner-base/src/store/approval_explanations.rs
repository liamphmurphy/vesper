//! The explainer queue on host approval cards (`approval_requests.explanation_*`).
//!
//! A host shell card starts `pending`; the explainer claims it
//! (`generating`), then writes `ready` with the text and model, or
//! `failed` / `unavailable`. Only cards still waiting for the person are
//! explained: once a card is decided, its explanation no longer matters.

use sqlx::PgExecutor;
use uuid::Uuid;

/// How long an explanation may stay queued or claimed before it's given up.
pub const EXPLANATION_GIVE_UP_MINUTES: i32 = 30;

/// One claimed card, with what the explainer needs to pick a model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaimedExplanation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub run_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub command: String,
    pub run_harness: String,
    pub run_model: String,
    pub chat_owner: Option<Uuid>,
}

/// Gives up explanations nobody needs any more: cards already decided (or
/// expired) and ones queued longer than [`EXPLANATION_GIVE_UP_MINUTES`].
pub async fn give_up_stale_explanations<'e>(db: impl PgExecutor<'e>) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE approval_requests SET explanation_state = 'failed', explanation_claimed_at = NULL \
         WHERE explanation_state IN ('pending', 'generating') \
           AND ((state <> 'pending' AND explanation_state = 'pending') \
                OR created_at < now() - make_interval(mins => $1))",
    )
    .bind(EXPLANATION_GIVE_UP_MINUTES)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}

/// Claims up to `limit` queued explanations of cards still waiting for the
/// person, oldest first.
pub async fn claim_pending_explanations<'e>(
    db: impl PgExecutor<'e>,
    limit: i64,
) -> sqlx::Result<Vec<ClaimedExplanation>> {
    sqlx::query_as(
        "WITH picked AS ( \
           SELECT id FROM approval_requests \
           WHERE explanation_state = 'pending' AND state = 'pending' \
           ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED \
         ), claimed AS ( \
           UPDATE approval_requests a SET explanation_state = 'generating', explanation_claimed_at = now() \
           FROM picked WHERE a.id = picked.id \
           RETURNING a.id, a.workspace_id, a.run_id, a.chat_id, \
             coalesce(a.action_detail->'tool_input'->>'command', '') AS command, a.created_at \
         ) \
         SELECT c.id, c.workspace_id, c.run_id, c.chat_id, c.command, \
           r.harness AS run_harness, r.model AS run_model, s.created_by AS chat_owner \
         FROM claimed c JOIN runs r ON r.id = c.run_id \
         LEFT JOIN chat_sessions s ON s.id = c.chat_id \
         ORDER BY c.created_at",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Writes a finished explanation to the claimed card, and to any other
/// card in the workspace still queued with the same command. Returns how
/// many cards it filled.
pub async fn finish_explanation<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    explanation: &str,
    model: &str,
) -> sqlx::Result<u64> {
    sqlx::query(
        "WITH card AS ( \
           SELECT workspace_id, action_detail->'tool_input'->>'command' AS command \
           FROM approval_requests WHERE id = $1 \
         ) \
         UPDATE approval_requests a \
         SET explanation = $2, explanation_model = $3, explanation_state = 'ready', \
             explanation_claimed_at = NULL \
         FROM card \
         WHERE (a.id = $1 AND a.explanation_state = 'generating') \
            OR (a.workspace_id = card.workspace_id AND a.explanation_state = 'pending' \
                AND a.action_detail->'tool_input'->>'command' = card.command)",
    )
    .bind(id)
    .bind(explanation)
    .bind(model)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}

/// Ends a claimed explanation without text: `failed` (the model call
/// failed) or `unavailable` (no model may explain it).
pub async fn end_explanation<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
) -> sqlx::Result<u64> {
    let state = if state == "unavailable" {
        "unavailable"
    } else {
        "failed"
    };
    sqlx::query(
        "UPDATE approval_requests SET explanation_state = $2, explanation_claimed_at = NULL \
         WHERE id = $1 AND explanation_state = 'generating'",
    )
    .bind(id)
    .bind(state)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}
