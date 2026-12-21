//! Bind both streaming previews and settlement to the user message for
//! this turn. A newer question may already be queued in the same chat.
use super::allowed;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub struct VisualTurn {
    pub question: String,
    web: bool,
}

impl VisualTurn {
    pub async fn load(
        pool: &PgPool,
        workspace: Uuid,
        chat: Uuid,
        turn: Uuid,
    ) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT m.body_md AS question,
                (NOT s.local_only AND NOT s.temporary AND NOT s.hidden
                 AND NOT COALESCE(sp.local_only,false)
                 AND NOT EXISTS (SELECT 1 FROM personas p WHERE p.local_only
                    AND p.id IN (m.persona_id,s.speaker_persona_id,s.persona_id,sp.persona_id))
                 AND COALESCE(r.resolved_spec->'harness_options'->>'web_search'='true',false)) AS web
             FROM chat_messages m
             JOIN chat_sessions s ON s.id=m.session_id
             JOIN run_turns t ON t.id=m.run_turn_id
             JOIN runs r ON r.id=t.run_id AND r.workspace_id=s.workspace_id
             LEFT JOIN chat_spaces sp ON sp.id=s.space_id
             WHERE s.workspace_id=$1 AND s.id=$2 AND t.id=$3 AND m.role='user'
               AND m.context_refs='[]'::jsonb AND octet_length(m.body_md)<=1200
               AND NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.message_id=m.id)
             ORDER BY m.seq DESC LIMIT 1",
        )
        .bind(workspace)
        .bind(chat)
        .bind(turn)
        .fetch_optional(pool)
        .await
    }

    pub fn permits_lookup(&self) -> bool {
        self.web && eligible(&self.question)
    }
}

pub(super) fn eligible(q: &str) -> bool {
    !q.trim().is_empty() && q.len() <= 1200 && !q.contains(['`', '/', '@']) && allowed(q)
}
