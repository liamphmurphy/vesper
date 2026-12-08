//! The sqlc queries `server/internal/personas` and `agents.GivePersona` call,
//! from `server/internal/store/queries/personas.sql` (plus
//! `AddRepositorySource` from `repositories.sql`), with Go's `store.Persona`
//! row. They are public so later ports (chats, runs, the runner) reuse them.
//!
//! Each query takes any Postgres executor (`&PgPool`, `&mut *tx`). sqlc's
//! `:one` "no rows" is `Ok(None)` here.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `personas` row (Go's `store.Persona`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Persona {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub tone: String,
    pub color: String,
    pub avatar_key: Option<String>,
    pub avatar_content_type: Option<String>,
    pub custom_instructions: String,
    pub is_default: bool,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revision: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub can_code: bool,
    pub can_generate_images: bool,
    pub repos: Vec<String>,
    pub can_create_personas: bool,
    pub can_create_svgs: bool,
    pub can_create_workflows: bool,
    pub can_create_connectors: bool,
    pub image_engine: String,
    pub in_chat_list: bool,
    pub default_harness: String,
    pub default_model: String,
    pub default_effort: String,
    pub character_svg: Option<String>,
    pub voice_mode: String,
    pub voice_name: String,
    pub voice_style: String,
    pub local_only: bool,
    pub suggest_followups: bool,
    /// jsonb (Go `json.RawMessage`): a `prgates.Policy`.
    pub pr_gates: serde_json::Value,
    pub code_mode: bool,
    /// jsonb (Go `json.RawMessage`): a `vmdeps.PersonaConfig`.
    pub vm_deps: serde_json::Value,
}

/// PersonaNameTaken: whether another of the person's personas already uses
/// this name (case-insensitive, trimmed).
pub async fn persona_name_taken<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    name: &str,
    except_id: Option<Uuid>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM personas
           WHERE workspace_id = $1 AND user_id = $2
             AND lower(btrim(name)) = lower(btrim($3::text))
             AND id IS DISTINCT FROM $4::uuid
         )::bool",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(name)
    .bind(except_id)
    .fetch_one(db)
    .await
}

/// GetPersona.
pub async fn get_persona<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as("SELECT * FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3")
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// ListPersonas: the default first, then most recently used, then by name.
pub async fn list_personas<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<Persona>> {
    sqlx::query_as(
        "SELECT * FROM personas WHERE workspace_id = $1 AND user_id = $2
         ORDER BY is_default DESC, last_used_at DESC NULLS LAST, lower(btrim(name)), id",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// DefaultPersona.
pub async fn default_persona<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as("SELECT * FROM personas WHERE workspace_id = $1 AND user_id = $2 AND is_default")
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// CountPersonas.
pub async fn count_personas<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "SELECT count(*)::int FROM personas WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_one(db)
    .await
}

/// ClearDefaultPersona: step one of a default swap, unsetting the current
/// default unless it is `keep_id`.
pub async fn clear_default_persona<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    keep_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE personas SET is_default = false, revision = revision + 1, updated_at = now()
         WHERE workspace_id = $1 AND user_id = $2 AND is_default AND id <> $3",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(keep_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// CreatePersona's parameters (Go's `store.CreatePersonaParams`).
#[derive(Debug, Clone, Default)]
pub struct CreatePersonaParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub tone: String,
    pub color: String,
    pub custom_instructions: String,
    pub is_default: bool,
    pub can_code: bool,
    pub can_generate_images: bool,
    pub repos: Vec<String>,
    pub can_create_personas: bool,
    pub can_create_svgs: bool,
    pub can_create_workflows: bool,
    pub can_create_connectors: bool,
    pub default_harness: String,
    pub default_model: String,
    pub default_effort: String,
    /// `None` takes the column default (true).
    pub suggest_followups: Option<bool>,
    /// `None` stores `{}`.
    pub pr_gates: Option<serde_json::Value>,
    /// `None` takes the column default (true).
    pub code_mode: Option<bool>,
    /// `None` stores `{}`.
    pub vm_deps: Option<serde_json::Value>,
}

/// CreatePersona.
pub async fn create_persona<'e>(
    db: impl PgExecutor<'e>,
    p: &CreatePersonaParams,
) -> sqlx::Result<Persona> {
    sqlx::query_as(
        "INSERT INTO personas (workspace_id, user_id, name, tone, color, custom_instructions, is_default, can_code, can_generate_images, repos, can_create_personas, can_create_svgs, can_create_workflows, can_create_connectors, default_harness, default_model, default_effort, suggest_followups, pr_gates, code_mode, vm_deps)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, COALESCE($18::boolean, true), COALESCE($19::jsonb, '{}'::jsonb), COALESCE($20::boolean, true), COALESCE($21::jsonb, '{}'::jsonb)) RETURNING *",
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.name)
    .bind(&p.tone)
    .bind(&p.color)
    .bind(&p.custom_instructions)
    .bind(p.is_default)
    .bind(p.can_code)
    .bind(p.can_generate_images)
    .bind(&p.repos)
    .bind(p.can_create_personas)
    .bind(p.can_create_svgs)
    .bind(p.can_create_workflows)
    .bind(p.can_create_connectors)
    .bind(&p.default_harness)
    .bind(&p.default_model)
    .bind(&p.default_effort)
    .bind(p.suggest_followups)
    .bind(&p.pr_gates)
    .bind(p.code_mode)
    .bind(&p.vm_deps)
    .fetch_one(db)
    .await
}

/// AddRepositorySource (`repositories.sql`): remembers a repository the
/// person used, ignoring one already known.
pub async fn add_repository_source<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    kind: &str,
    name: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO repository_sources (workspace_id, user_id, kind, name) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(kind)
    .bind(name)
    .execute(db)
    .await
    .map(|_| ())
}

/// SetPersonaImageEngine: the engine (`""` inherits the workspace's) is
/// changed apart from UpdatePersona; it bumps the revision like any edit.
pub async fn set_persona_image_engine<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    image_engine: &str,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET image_engine = $4, revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .bind(image_engine)
    .fetch_optional(db)
    .await
}

/// SetPersonaCharacter's parameters.
#[derive(Debug, Clone, Default)]
pub struct SetPersonaCharacterParams {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub character_svg: String,
    /// Whether to replace the fallback avatar with `avatar_key` and
    /// `avatar_content_type` (both `None` clears it).
    pub set_avatar: bool,
    pub avatar_key: Option<String>,
    pub avatar_content_type: Option<String>,
}

/// SetPersonaCharacter: sets the persona's animated SVG character and
/// optionally updates or clears its fallback raster avatar.
pub async fn set_persona_character<'e>(
    db: impl PgExecutor<'e>,
    p: &SetPersonaCharacterParams,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET
           character_svg = $4::text,
           avatar_key = CASE WHEN $5::bool THEN $6::text ELSE avatar_key END,
           avatar_content_type = CASE WHEN $5::bool THEN $7::text ELSE avatar_content_type END,
           revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING *",
    )
    .bind(p.id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.character_svg)
    .bind(p.set_avatar)
    .bind(&p.avatar_key)
    .bind(&p.avatar_content_type)
    .fetch_optional(db)
    .await
}

/// LockPersonaOwner: serializes one person's persona writes (default swap,
/// the per-person cap, name checks) for the rest of the transaction.
pub async fn lock_persona_owner<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('personas:' || $1::uuid::text || ':' || $2::uuid::text, 0))",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// UpdatePersona's parameters: `None` leaves a column unchanged.
#[derive(Debug, Clone, Default)]
pub struct UpdatePersonaParams {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub revision: i32,
    pub name: Option<String>,
    pub tone: Option<String>,
    pub color: Option<String>,
    pub custom_instructions: Option<String>,
    pub can_code: Option<bool>,
    pub can_generate_images: Option<bool>,
    pub can_create_personas: Option<bool>,
    pub can_create_svgs: Option<bool>,
    pub can_create_workflows: Option<bool>,
    pub can_create_connectors: Option<bool>,
    pub repos: Option<Vec<String>>,
    pub in_chat_list: Option<bool>,
    pub suggest_followups: Option<bool>,
    pub code_mode: Option<bool>,
    pub default_harness: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub voice_mode: Option<String>,
    pub voice_name: Option<String>,
    pub voice_style: Option<String>,
    pub pr_gates: Option<serde_json::Value>,
    pub vm_deps: Option<serde_json::Value>,
}

/// UpdatePersona: no row when the persona isn't the caller's or the
/// revision is stale.
pub async fn update_persona<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdatePersonaParams,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET
           name = COALESCE($5::text, name),
           tone = COALESCE($6::text, tone),
           color = COALESCE($7::text, color),
           custom_instructions = COALESCE($8::text, custom_instructions),
           can_code = COALESCE($9::boolean, can_code),
           can_generate_images = COALESCE($10::boolean, can_generate_images),
           can_create_personas = COALESCE($11::boolean, can_create_personas),
           can_create_svgs = COALESCE($12::boolean, can_create_svgs),
           can_create_workflows = COALESCE($13::boolean, can_create_workflows),
           can_create_connectors = COALESCE($14::boolean, can_create_connectors),
           repos = COALESCE($15::text[], repos),
           in_chat_list = COALESCE($16::boolean, in_chat_list),
           suggest_followups = COALESCE($17::boolean, suggest_followups),
           code_mode = COALESCE($18::boolean, code_mode),
           default_harness = COALESCE($19::text, default_harness),
           default_model = COALESCE($20::text, default_model),
           default_effort = COALESCE($21::text, default_effort),
           voice_mode = COALESCE($22::text, voice_mode),
           voice_name = COALESCE($23::text, voice_name),
           voice_style = COALESCE($24::text, voice_style),
           pr_gates = COALESCE($25::jsonb, pr_gates),
           vm_deps = COALESCE($26::jsonb, vm_deps),
           revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND revision = $4
         RETURNING *",
    )
    .bind(p.id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.revision)
    .bind(&p.name)
    .bind(&p.tone)
    .bind(&p.color)
    .bind(&p.custom_instructions)
    .bind(p.can_code)
    .bind(p.can_generate_images)
    .bind(p.can_create_personas)
    .bind(p.can_create_svgs)
    .bind(p.can_create_workflows)
    .bind(p.can_create_connectors)
    .bind(&p.repos)
    .bind(p.in_chat_list)
    .bind(p.suggest_followups)
    .bind(p.code_mode)
    .bind(&p.default_harness)
    .bind(&p.default_model)
    .bind(&p.default_effort)
    .bind(&p.voice_mode)
    .bind(&p.voice_name)
    .bind(&p.voice_style)
    .bind(&p.pr_gates)
    .bind(&p.vm_deps)
    .fetch_optional(db)
    .await
}

/// MarkDefaultPersona: step two of a default swap. A persona that is
/// already the default is returned unchanged.
pub async fn mark_default_persona<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET is_default = true,
           revision = CASE WHEN is_default THEN revision ELSE revision + 1 END,
           updated_at = CASE WHEN is_default THEN updated_at ELSE now() END
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// LockPersonaChats: before a delete, lock the chats the persona hosts,
/// speaks in or joined, in the same order a message post takes them (chat,
/// then persona), so the two never deadlock.
pub async fn lock_persona_chats<'e>(db: impl PgExecutor<'e>, persona_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT c.id FROM chat_sessions c
         WHERE c.persona_id = $1::uuid OR c.speaker_persona_id = $1::uuid
            OR c.id IN (SELECT cp.chat_id FROM chat_participants cp WHERE cp.persona_id = $1::uuid)
         ORDER BY c.id FOR UPDATE OF c",
    )
    .bind(persona_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// DeletePersona.
pub async fn delete_persona<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "DELETE FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3 RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// PromoteDefaultPersona: after the default is deleted, the most recently
/// used remaining persona (ties to the most recently created) becomes the
/// default. A no-op when none remain.
pub async fn promote_default_persona<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE personas SET is_default = true, revision = revision + 1, updated_at = now()
         WHERE id = (
           SELECT p.id FROM personas p WHERE p.workspace_id = $1 AND p.user_id = $2
           ORDER BY p.last_used_at DESC NULLS LAST, p.created_at DESC, p.id DESC LIMIT 1
         ) AND NOT EXISTS (
           SELECT 1 FROM personas d WHERE d.workspace_id = $1 AND d.user_id = $2 AND d.is_default
         )",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// SetPersonaAvatar: points the persona at a stored avatar, or clears it
/// (and any SVG character) with both arguments `None`.
pub async fn set_persona_avatar<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    avatar_key: Option<&str>,
    avatar_content_type: Option<&str>,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET
           avatar_key = $4::text,
           avatar_content_type = $5::text,
           character_svg = NULL,
           revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .bind(avatar_key)
    .bind(avatar_content_type)
    .fetch_optional(db)
    .await
}

/// ClearPersonaCharacter: clears the persona's SVG character and its
/// fallback avatar blob pointers.
pub async fn clear_persona_character<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET
           character_svg = NULL,
           avatar_key = NULL,
           avatar_content_type = NULL,
           revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// PersonaChatIDs: chats that show the persona, as host or as a participant.
pub async fn persona_chat_ids<'e>(
    db: impl PgExecutor<'e>,
    persona_id: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM chat_sessions WHERE persona_id = $1::uuid
         UNION SELECT chat_id FROM chat_participants WHERE persona_id = $1::uuid
         ORDER BY 1",
    )
    .bind(persona_id)
    .fetch_all(db)
    .await
}

/// NotifyChatsUpdated: `chat.updated` for chats whose embedded persona
/// summary changed without a `chat_sessions` write. Delivered on commit.
pub async fn notify_chats_updated<'e>(db: impl PgExecutor<'e>, ids: &[String]) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT pg_notify('vesper_changes', json_build_object('type', 'chat.updated', 'ids', $1::text[])::text)",
    )
    .bind(ids)
    .execute(db)
    .await
    .map(|_| ())
}

/// SeedDefaultPersona: a new person's built-in "Assistant" default; no row
/// when they already have a default.
pub async fn seed_default_persona<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "INSERT INTO personas (workspace_id, user_id, name, is_default,
             can_code, can_generate_images, can_create_personas, can_create_svgs,
             can_create_workflows, can_create_connectors)
         VALUES ($1, $2, 'Assistant', true, true, true, true, true, true, true)
         ON CONFLICT DO NOTHING RETURNING *",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// CreatePersonaForAgent: the persona of a work record made outside a
/// persona (the seed, `POST /agents`), with the record's own id so the two
/// stay one actor.
#[allow(clippy::too_many_arguments)] // mirrors sqlc's CreatePersonaForAgentParams
pub async fn create_persona_for_agent<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    name: &str,
    color: &str,
    default_harness: &str,
    default_model: &str,
    default_effort: &str,
) -> sqlx::Result<Persona> {
    sqlx::query_as(
        "INSERT INTO personas (id, workspace_id, user_id, name, color, default_harness, default_model, default_effort)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .bind(name)
    .bind(color)
    .bind(default_harness)
    .bind(default_model)
    .bind(default_effort)
    .fetch_one(db)
    .await
}

/// PersonaOwnerOf: the persona sharing this agent's id; no row for a
/// chat-only agent (the Personal Assistant) or an archived agent that never
/// became a persona.
pub async fn persona_owner_of<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as("SELECT p.* FROM personas p WHERE p.id = $1 AND p.workspace_id = $2")
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// SyncPersonaDefaultModel: keeps a working persona's default
/// harness/model/effort mirrored with its agent definition.
pub async fn sync_persona_default_model<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    default_harness: &str,
    default_model: &str,
    default_effort: &str,
) -> sqlx::Result<Option<Persona>> {
    sqlx::query_as(
        "UPDATE personas SET
           default_harness = $3,
           default_model = $4,
           default_effort = $5,
           revision = revision + 1, updated_at = now()
         WHERE id = $1 AND workspace_id = $2
         RETURNING *",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(default_harness)
    .bind(default_model)
    .bind(default_effort)
    .fetch_optional(db)
    .await
}
