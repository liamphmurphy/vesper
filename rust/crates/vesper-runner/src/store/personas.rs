//! Port of the sqlc queries in `server/internal/store/queries/personas.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// `SetPersonaPRGates` (`personas.sql`).
pub async fn set_persona_pr_gates<'e>(
    db: impl PgExecutor<'e>,
    pr_gates: &serde_json::Value,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<crate::personas::Persona>> {
    sqlx::query_as(
        r#"UPDATE personas SET pr_gates = $1::jsonb, revision = revision + 1, updated_at = now()
WHERE id = $2 AND workspace_id = $3 AND user_id = $4
RETURNING id, workspace_id, user_id, name, tone, color, avatar_key, avatar_content_type, custom_instructions, is_default, last_used_at, revision, created_at, updated_at, can_code, can_generate_images, repos, can_create_personas, can_create_svgs, can_create_workflows, can_create_connectors, image_engine, in_chat_list, default_harness, default_model, default_effort, character_svg, voice_mode, voice_name, voice_style, local_only, suggest_followups, pr_gates, code_mode, vm_deps"#,
    )
        .bind(pr_gates)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}
