//! The sqlc queries `designs` uses (`server/internal/store/designs.sql.go`
//! and the few others it reaches), copied verbatim with columns expanded.

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_db::models::{DesignAsset, DesignProposal};

use super::service::Settings;

pub(crate) const PROPOSAL_COLUMNS: &str = "id, canvas_id, chat_id, run_id, agent_id, base_seq, summary, ops, status, decisions, result_seq, created_at, resolved_at, turn_id";
const ASSET_COLUMNS: &str =
    "canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes, created_at";

/// The inputs of `CreateDesignProposalParams`.
pub(crate) struct NewProposal {
    pub canvas_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub agent_id: Uuid,
    pub base_seq: i32,
    pub summary: String,
    pub ops: Value,
    pub status: String,
    pub result_seq: Option<i32>,
}

pub(crate) async fn create_design_proposal(
    c: &mut PgConnection,
    p: &NewProposal,
) -> sqlx::Result<DesignProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO design_proposals (canvas_id, chat_id, run_id, turn_id, agent_id, base_seq, summary, ops, status, result_seq, resolved_at)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
  CASE WHEN $9::text IN ('pending', 'draft') THEN NULL ELSE now() END)
RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(p.canvas_id)
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.turn_id)
    .bind(p.agent_id)
    .bind(p.base_seq)
    .bind(&p.summary)
    .bind(&p.ops)
    .bind(&p.status)
    .bind(p.result_seq)
    .fetch_one(c)
    .await
}

pub(crate) async fn get_design_settings(c: &mut PgConnection, id: Uuid) -> sqlx::Result<Settings> {
    sqlx::query_as(
        "SELECT cv.id AS canvas_id,
  COALESCE(s.direct_edit, false)::boolean AS direct_edit,
  COALESCE(s.persona_paused, false)::boolean AS persona_paused
FROM chat_canvases cv LEFT JOIN design_settings s ON s.canvas_id = cv.id
WHERE cv.id = $1",
    )
    .bind(id)
    .fetch_one(c)
    .await
}

pub(crate) async fn upsert_design_settings(
    c: &mut PgConnection,
    id: Uuid,
    direct_edit: bool,
    persona_paused: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO design_settings (canvas_id, direct_edit, persona_paused)
VALUES ($1, $2, $3)
ON CONFLICT (canvas_id) DO UPDATE SET direct_edit = EXCLUDED.direct_edit, persona_paused = EXCLUDED.persona_paused,
  updated_at = now()",
    )
    .bind(id)
    .bind(direct_edit)
    .bind(persona_paused)
    .execute(c)
    .await
    .map(|_| ())
}

pub(crate) async fn copy_design_assets(
    c: &mut PgConnection,
    to_canvas: Uuid,
    from_canvas: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO design_assets (canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes)
SELECT $1::uuid, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes FROM design_assets WHERE canvas_id = $2::uuid",
    )
    .bind(to_canvas)
    .bind(from_canvas)
    .execute(c)
    .await
    .map(|_| ())
}

pub(crate) async fn get_design_asset(
    c: &mut PgConnection,
    canvas_id: Uuid,
    id: &str,
) -> sqlx::Result<Option<DesignAsset>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ASSET_COLUMNS} FROM design_assets WHERE canvas_id = $1 AND id = $2"
    )))
    .bind(canvas_id)
    .bind(id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn create_design_asset(
    c: &mut PgConnection,
    p: &crate::slides::NewAsset,
) -> sqlx::Result<DesignAsset> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO design_assets (canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {ASSET_COLUMNS}"
    )))
    .bind(p.canvas_id)
    .bind(&p.id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.blob_key)
    .bind(&p.mime)
    .bind(p.width)
    .bind(p.height)
    .bind(p.size_bytes)
    .fetch_one(c)
    .await
}

pub(crate) async fn get_design_draft(
    c: &mut PgConnection,
    canvas_id: Uuid,
    turn_id: Option<Uuid>,
) -> sqlx::Result<Option<DesignProposal>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS} FROM design_proposals WHERE canvas_id = $1 AND turn_id = $2 AND status = 'draft'"
    )))
    .bind(canvas_id)
    .bind(turn_id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn update_design_draft(
    c: &mut PgConnection,
    id: Uuid,
    ops: &Value,
    summary: &str,
) -> sqlx::Result<DesignProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE design_proposals SET ops = $1, summary = $2 WHERE id = $3 AND status = 'draft' RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(ops)
    .bind(summary)
    .bind(id)
    .fetch_one(c)
    .await
}

pub(crate) async fn settled_design_drafts(
    c: &mut PgConnection,
    canvas_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<Vec<DesignProposal>> {
    sqlx::query_as(
        "SELECT p.id, p.canvas_id, p.chat_id, p.run_id, p.agent_id, p.base_seq, p.summary, p.ops, p.status, p.decisions, p.result_seq, p.created_at, p.resolved_at, p.turn_id FROM design_proposals p
LEFT JOIN run_turns t ON t.id = p.turn_id
WHERE p.status = 'draft'
  AND ($1::uuid IS NULL OR p.canvas_id = $1::uuid)
  AND ($2::uuid IS NULL OR p.turn_id = $2::uuid)
  AND (t.id IS NULL OR t.status <> 'running')
ORDER BY p.created_at, p.id",
    )
    .bind(canvas_id)
    .bind(turn_id)
    .fetch_all(c)
    .await
}

pub(crate) async fn lock_design_draft(
    c: &mut PgConnection,
    id: Uuid,
) -> sqlx::Result<Option<DesignProposal>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS} FROM design_proposals WHERE id = $1 AND status = 'draft' FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn delete_design_draft(c: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM design_proposals WHERE id = $1 AND status = 'draft'")
        .bind(id)
        .execute(c)
        .await
        .map(|_| ())
}

pub(crate) async fn design_has_only_persona_work(
    c: &mut PgConnection,
    canvas_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT (NOT EXISTS (SELECT 1 FROM chat_canvas_versions v WHERE v.canvas_id = $1 AND v.author_type = 'user' AND v.seq > 1)
   AND NOT EXISTS (SELECT 1 FROM design_proposals p WHERE p.canvas_id = $1 AND p.status IN ('pending', 'resolved')))::bool AS only_persona",
    )
    .bind(canvas_id)
    .fetch_one(c)
    .await
}

pub(crate) async fn publish_design_draft(
    c: &mut PgConnection,
    id: Uuid,
    status: &str,
    ops: &Value,
    base_seq: i32,
    result_seq: Option<i32>,
) -> sqlx::Result<DesignProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE design_proposals SET status = $1, ops = $2, base_seq = $3, result_seq = $4,
  resolved_at = CASE WHEN $1::text = 'applied' THEN now() ELSE NULL END
WHERE id = $5 AND status = 'draft' RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(status)
    .bind(ops)
    .bind(base_seq)
    .bind(result_seq)
    .bind(id)
    .fetch_one(c)
    .await
}

pub(crate) async fn lock_design_proposal(
    c: &mut PgConnection,
    id: Uuid,
    canvas_id: Uuid,
) -> sqlx::Result<Option<DesignProposal>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_COLUMNS} FROM design_proposals WHERE id = $1 AND canvas_id = $2 FOR UPDATE"
    )))
    .bind(id)
    .bind(canvas_id)
    .fetch_optional(c)
    .await
}

pub(crate) async fn resolve_design_proposal(
    c: &mut PgConnection,
    id: Uuid,
    decisions: &Value,
    result_seq: Option<i32>,
) -> sqlx::Result<DesignProposal> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE design_proposals SET status = 'resolved', decisions = $1, result_seq = $2, resolved_at = now()
WHERE id = $3 RETURNING {PROPOSAL_COLUMNS}"
    )))
    .bind(decisions)
    .bind(result_seq)
    .bind(id)
    .fetch_one(c)
    .await
}

/// `MarkMyCanvasReviewed`: `None` when the canvas isn't the person's or `seq`
/// is past its last version.
pub(crate) async fn mark_my_canvas_reviewed(
    c: &mut PgConnection,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
    seq: i32,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "UPDATE chat_canvases cv SET reviewed_seq = GREATEST(cv.reviewed_seq, $1::int)
FROM chat_sessions c
WHERE cv.id = $2 AND c.id = cv.session_id AND c.workspace_id = $3 AND c.created_by = $4 AND NOT c.hidden
  AND $1::int <= (SELECT max(seq) FROM chat_canvas_versions WHERE canvas_id = cv.id)
RETURNING cv.reviewed_seq",
    )
    .bind(seq)
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(c)
    .await
}

/// `AppendChatMessage` for a system message with a canvas context ref.
pub(crate) async fn append_system_message(
    c: &mut PgConnection,
    chat: Uuid,
    body: &str,
    context_refs: &Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "WITH next AS (
  SELECT COALESCE(MAX(m.seq), 0) + 1 AS seq FROM chat_messages m WHERE m.session_id = $1
), ins AS (
  INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, persona_id)
  SELECT $1, next.seq, $2, $3, $4, $5, $6, $7,
         $8, $9, $10, $11
  FROM next RETURNING id, session_id, seq, role, body_md, harness, model, run_id, run_turn_id, context_refs, citations, usage, created_at, code_changes, persona_id, git_branch, git_commit_sha, checklist_state, bookmarked, bookmarked_at, suggested_prompts
), touch AS (
  UPDATE chat_sessions SET last_message_at = (SELECT created_at FROM ins), updated_at = now()
  WHERE id = $1
)
SELECT id FROM ins",
    )
    .bind(chat)
    .bind("system")
    .bind(body)
    .bind(None::<String>)
    .bind(None::<String>)
    .bind(None::<Uuid>)
    .bind(None::<Uuid>)
    .bind(context_refs)
    .bind(Value::Array(Vec::new()))
    .bind(None::<Value>)
    .bind(None::<Uuid>)
    .execute(c)
    .await
    .map(|_| ())
}
