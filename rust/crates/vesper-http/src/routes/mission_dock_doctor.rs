//! Mission Control, Dock Chats, and Runtime Doctor routes, ported from
//! `server/internal/httpapi/{mission.go,dock_chats.go,doctor.go}`.
//!
//! Mounts all 6 routes:
//! - `GET  /api/v1/mission/push-requests`
//! - `POST /api/v1/mission/clear`
//! - `GET  /api/v1/dock-chats`
//! - `POST /api/v1/dock-chats`
//! - `GET  /api/v1/doctor`
//! - `POST /api/v1/doctor/repair`

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;
use vesper_comms::mail::service::Service as MailService;
use vesper_comms::msgbridge::service::Service as MsgBridgeService;
use vesper_core::auth::UserEmails;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_db::models::PushRequest;
use vesper_db::secrets::Service as SecretsService;
use vesper_dev::pushreq::{self, GitHub as PushReqGitHub};
use vesper_knowledge::artifacts::{self, PUBLISHED, PageChange, SUGGESTED};
use vesper_knowledge::wiki::reviews::ReviewDecision;
use vesper_knowledge::wiki::service::Service as WikiService;
use vesper_runner::agents::store as agent_store;
use vesper_runner::doctor::{self, BridgeConfigSummary, BridgeInspector, BridgeTransportHealth};
use vesper_runner::heartbeat::Service as HeartbeatService;
use vesper_runner::personas::store::Persona;
use vesper_runner::runs::chat_compact::effective_chat_auto_rollover_with_workspace;
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::store::chat as q_chat;
use vesper_runner::store::chat_spaces as q_spaces;
use vesper_runner::store::coordinator as q_coord;
use vesper_runner::store::models::{ChatRepository as StoreChatRepository, ChatSession};
use vesper_runner::store::runner as q_runner;
use vesper_runner::store::scheduled_tasks as q_sched;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const JSON_BODY_LIMIT: usize = 256 << 10;
const DOCTOR_REPAIR_BODY_LIMIT: usize = 16 << 10;
const MAX_CLEAR_IDS: usize = 500;

type Handled = Result<Response, ApiError>;

/// Non-OpenAPI `(METHOD, path)` entries mounted by this module (relative to `/api/v1`).
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/mission/push-requests"),
    ("POST", "/mission/clear"),
    ("GET", "/dock-chats"),
    ("POST", "/dock-chats"),
    ("GET", "/doctor"),
    ("POST", "/doctor/repair"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/mission/push-requests",
            get(list_mission_push_requests),
        )
        .route("/api/v1/mission/clear", post(clear_mission_queue))
        .route(
            "/api/v1/dock-chats",
            get(list_dock_chats).post(add_dock_chat),
        )
        .route("/api/v1/doctor", get(run_doctor))
        .route("/api/v1/doctor/repair", post(repair_doctor))
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn secret_box_from_env() -> Result<Option<Arc<SecretBox>>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw)
        .map(|opt| opt.map(Arc::new))
        .map_err(|e| ApiError::internal("secrets key", e))
}

async fn reveal_github_token(pool: &PgPool, ws: Uuid) -> Result<String, ApiError> {
    let Some(sbox) = secret_box_from_env()? else {
        return Ok(String::new());
    };
    let svc = SecretsService::new(pool.clone(), Some(sbox));
    match svc.reveal(ws, "git:pat").await {
        Ok(tok) => Ok(tok.trim().to_owned()),
        Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(String::new()),
        Err(err) => Err(ApiError::from(err)),
    }
}

fn parse_mission_uuid_set(
    raw: Option<&[String]>,
    field: &str,
) -> Result<(Option<HashSet<Uuid>>, Vec<Uuid>), ApiError> {
    let Some(items) = raw else {
        return Ok((None, Vec::new()));
    };
    if items.len() > MAX_CLEAR_IDS {
        return Err(ApiError::from(AppError::invalid(field, "at most 500 ids")));
    }
    let mut set = HashSet::with_capacity(items.len());
    let mut list = Vec::with_capacity(items.len());
    for s in items {
        let id = Uuid::parse_str(s.trim())
            .map_err(|_| ApiError::from(AppError::invalid(field, format!("invalid UUID {s:?}"))))?;
        if set.insert(id) {
            list.push(id);
        }
    }
    Ok((Some(set), list))
}

fn validate_inbox_ids(raw: &[String]) -> Result<Vec<String>, ApiError> {
    if raw.len() > MAX_CLEAR_IDS {
        return Err(ApiError::from(AppError::invalid(
            "inbox_ids",
            "at most 500 ids",
        )));
    }
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() || trimmed.len() > 200 {
            return Err(ApiError::from(AppError::invalid(
                "inbox_ids",
                "each id must be 1..=200 characters",
            )));
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

/// Validates dock chat scope matching Go's
/// `^(page:[0-9a-f-]{36}|app:[a-z0-9][a-z0-9_:-]{0,63})$`.
pub fn valid_dock_scope(scope: &str) -> bool {
    if let Some(rest) = scope.strip_prefix("page:") {
        return rest.len() == 36
            && rest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'));
    }
    if let Some(rest) = scope.strip_prefix("app:") {
        let bytes = rest.as_bytes();
        if bytes.is_empty() || bytes.len() > 64 {
            return false;
        }
        let first_ok = matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9');
        let tail_ok = bytes[1..]
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b':' | b'-'));
        return first_ok && tail_ok;
    }
    false
}

// ---------------------------------------------------------------------------
// 1. Mission Control (`server/internal/httpapi/mission.go`)
// ---------------------------------------------------------------------------

fn mission_push_request_row_to_json(r: &sqlx::postgres::PgRow) -> Value {
    let id: Uuid = r.try_get("id").unwrap_or_default();
    let chat_id: Uuid = r.try_get("chat_id").unwrap_or_default();
    let chat_title: String = r.try_get("chat_title").unwrap_or_default();
    let space_id: Option<Uuid> = r.try_get("space_id").ok().flatten();
    let repo_url: String = r.try_get("repo_url").unwrap_or_default();
    let branch: String = r.try_get("branch").unwrap_or_default();
    let base_branch: String = r.try_get("base_branch").unwrap_or_default();
    let base_sha: String = r.try_get("base_sha").unwrap_or_default();
    let head_sha: String = r.try_get("head_sha").unwrap_or_default();
    let title: String = r.try_get("title").unwrap_or_default();
    let body: String = r.try_get("body").unwrap_or_default();
    let draft: bool = r.try_get("draft").unwrap_or(false);
    let state_str: String = r.try_get("state").unwrap_or_default();
    let auto: bool = r.try_get("auto").unwrap_or(false);
    let pr_url: Option<String> = r.try_get("pr_url").ok().flatten();
    let pr_number: Option<i32> = r.try_get("pr_number").ok().flatten();
    let pr_state: Option<String> = r.try_get("pr_state").ok().flatten();
    let gate_report: Option<Value> = r.try_get("gate_report").ok().flatten();
    let error: Option<String> = r.try_get("error").ok().flatten();
    let run_id: Option<Uuid> = r.try_get("run_id").ok().flatten();
    let message_id: Option<Uuid> = r.try_get("message_id").ok().flatten();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let decided_at: Option<DateTime<Utc>> = r.try_get("decided_at").ok().flatten();
    let commits: Value = r.try_get("commits").unwrap_or_else(|_| json!([]));
    let files: Value = r.try_get("files").unwrap_or_else(|_| json!([]));

    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("repository".into(), json!(repo_url));
    obj.insert("branch".into(), json!(branch));
    obj.insert("base_branch".into(), json!(base_branch));
    obj.insert("base_sha".into(), json!(base_sha));
    obj.insert("head_sha".into(), json!(head_sha));
    obj.insert("title".into(), json!(title));
    obj.insert("body".into(), json!(body));
    obj.insert("draft".into(), json!(draft));
    obj.insert("state".into(), json!(state_str));
    obj.insert("auto".into(), json!(auto));
    obj.insert("commits".into(), commits);
    obj.insert("files".into(), files);
    obj.insert("created_at".into(), json!(created_at));
    obj.insert("chat_id".into(), json!(chat_id));
    obj.insert("chat_title".into(), json!(chat_title));
    if let Some(v) = space_id {
        obj.insert("space_id".into(), json!(v));
    }
    if let Some(v) = pr_url {
        obj.insert("pr_url".into(), json!(v));
    }
    if let Some(v) = pr_number {
        obj.insert("pr_number".into(), json!(v));
    }
    if let Some(v) = pr_state {
        obj.insert("pr_state".into(), json!(v));
    }
    if let Some(v) = gate_report
        && !v.is_null()
    {
        obj.insert("gate_report".into(), v);
    }
    if let Some(v) = error {
        obj.insert("error".into(), json!(v));
    }
    if let Some(v) = run_id {
        obj.insert("run_id".into(), json!(v));
    }
    if let Some(v) = message_id {
        obj.insert("message_id".into(), json!(v));
    }
    if let Some(v) = decided_at {
        obj.insert("decided_at".into(), json!(v));
    }
    Value::Object(obj)
}

/// `GET /api/v1/mission/push-requests`
async fn list_mission_push_requests(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT p.*, c.title AS chat_title, c.space_id AS space_id \
         FROM push_requests p \
         JOIN chat_sessions c ON c.id = p.chat_id \
         WHERE p.workspace_id = $1 AND p.user_id = $2 \
           AND p.state IN ('staging', 'pending', 'pushing') \
         ORDER BY p.created_at DESC, p.id DESC \
         LIMIT 100",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list mission push requests", e))?;

    let items: Vec<Value> = rows.iter().map(mission_push_request_row_to_json).collect();
    Ok(no_store_json(StatusCode::OK, &json!({ "requests": items })))
}

#[derive(Debug, Default, Deserialize)]
struct MissionClearRequest {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    inbox_ids: Option<Vec<String>>,
    #[serde(default)]
    push_request_ids: Option<Vec<String>>,
    #[serde(default)]
    knowledge_review_ids: Option<Vec<String>>,
    #[serde(default)]
    mail_triage_ids: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
struct MissionClearResponse {
    cleared_total: usize,
    inbox_cleared_ids: Vec<String>,
    push_requests_declined: usize,
    knowledge_reviews_dismissed: usize,
    mail_triage_cleared_ids: Vec<String>,
}

const LIST_UNREAD_INBOX_IDS_SQL: &str = r#"
WITH items AS (
 SELECT ('approval:'||a.id)::text AS id, a.created_at, a.state <> 'pending' AS resolved
 FROM approval_requests a JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND cs.created_by=$2
 UNION ALL
 SELECT ('pr_ci_failed:push:'||pr.id)::text, coalesce(pf.ci_failed_at, pf.updated_at)::timestamptz, false
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
   AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL
   AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
   AND pf.ci_state='failing' AND pf.failed_checks_count > 0
 UNION ALL
 SELECT ('pr_review_comments:push:'||pr.id)::text, coalesce(pf.review_updated_at, pf.updated_at)::timestamptz, false
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
   AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL
   AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
   AND pf.unresolved_threads > 0
 UNION ALL
 SELECT 'pr_approved:'||g.id||':'||(extract(epoch FROM g.approved_at)*1000)::bigint, g.approved_at, false
 FROM github_pr_approvals g
 WHERE g.workspace_id=$1 AND g.approved_at>now()-interval '14 days'
 UNION ALL
 SELECT 'suggestion:'||v.id, v.created_at, v.state<>'suggested'
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1
   AND v.state IN ('suggested','published','rejected') AND v.based_on_version_id IS NOT NULL
 UNION ALL
 SELECT 'mockup:'||v.id, v.created_at, (v.review_state<>'pending' OR v.id<>ar.current_version_id)
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1
   AND ar.type='mockup' AND v.review_state IS NOT NULL
 UNION ALL
 SELECT 'scheduled:'||r.id, r.finished_at, false
 FROM scheduled_task_runs r JOIN scheduled_tasks st ON st.id=r.task_id
 WHERE st.workspace_id=$1 AND st.user_id=$2 AND r.finished_at IS NOT NULL
   AND ((st.kind='custom_app' AND r.state='failed') OR (st.kind<>'custom_app' AND r.state IN ('done','failed')))
 UNION ALL
 SELECT 'connector_approval:'||a.id, a.created_at, a.state<>'pending'
 FROM connector_approvals a
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'secret_approval:'||a.id, a.created_at, a.state<>'pending'
 FROM user_secret_approvals a
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'vm_dep_approval:'||r.id, r.created_at, r.state<>'pending'
 FROM vm_dependency_requests r
 WHERE r.workspace_id=$1 AND r.user_id=$2 AND r.state='pending'
 UNION ALL
 SELECT 'secret_expiring:'||us.id||':'||extract(epoch FROM us.expires_at)::bigint, us.expires_at-interval '1 day', false
 FROM user_secrets us
 WHERE us.workspace_id=$1 AND us.user_id=$2 AND us.expires_at<now()+interval '1 day'
 UNION ALL
 SELECT 'workflow_gate:'||s.id, s.created_at, s.state<>'waiting'
 FROM workflow_steps s JOIN workflow_runs wr ON wr.id=s.run_id
 WHERE wr.workspace_id=$1 AND wr.user_id=$2 AND (s.state='waiting' OR s.decision<>'')
 UNION ALL
 SELECT ('budget_paused:'||cs.id)::text, cs.updated_at, (cs.coordinator_state <> 'paused_budget')
 FROM chat_sessions cs
 WHERE cs.workspace_id=$1 AND cs.created_by=$2
   AND cs.parent_coordinator_chat_id IS NOT NULL AND NOT cs.archived
   AND cs.coordinator_state='paused_budget'
 UNION ALL
 SELECT ('space_memory_proposal:'||smp.id)::text, smp.created_at, (smp.state <> 'pending')
 FROM space_memory_proposals smp
 WHERE smp.workspace_id=$1 AND smp.user_id=$2 AND smp.state='pending'
 UNION ALL
 SELECT ('skill_proposal:'||sp.id)::text, sp.created_at, (sp.status <> 'pending')
 FROM skill_proposals sp LEFT JOIN chat_sessions cs ON cs.id=sp.chat_id
 WHERE sp.workspace_id=$1 AND sp.status='pending'
   AND (sp.chat_id IS NULL OR cs.created_by=$2)
)
SELECT items.id
FROM items LEFT JOIN inbox_reads rd ON rd.user_id=$2 AND rd.item_id=items.id
WHERE NOT items.resolved AND (rd.read_at IS NULL OR rd.read_at<items.created_at)
"#;

#[derive(sqlx::FromRow)]
struct PendingKnowledgeReviewRow {
    id: Uuid,
    artifact_id: Uuid,
    state: String,
    review_state: Option<String>,
    changes: Value,
}

/// `POST /api/v1/mission/clear`
async fn clear_mission_queue(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let bytes = to_bytes(body, JSON_BODY_LIMIT)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "request body too large")))?;
    let req: MissionClearRequest = if bytes.iter().all(u8::is_ascii_whitespace) {
        MissionClearRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON body")))?
    };

    let scope = {
        let s = req.scope.trim().to_ascii_lowercase();
        if s.is_empty() { "all".to_owned() } else { s }
    };
    if !matches!(
        scope.as_str(),
        "all" | "inbox" | "pushes" | "knowledge" | "mail"
    ) {
        return Err(ApiError::from(AppError::invalid(
            "scope",
            "must be all, inbox, pushes, knowledge, or mail",
        )));
    }

    let mut out = MissionClearResponse {
        cleared_total: 0,
        inbox_cleared_ids: Vec::new(),
        push_requests_declined: 0,
        knowledge_reviews_dismissed: 0,
        mail_triage_cleared_ids: Vec::new(),
    };

    // 1. Inbox items (mark read/done; non-destructive and reversible).
    if req.inbox_ids.is_some() || scope == "all" || scope == "inbox" {
        let ids = if let Some(explicit) = req.inbox_ids.as_deref() {
            validate_inbox_ids(explicit)?
        } else {
            sqlx::query_scalar::<_, String>(LIST_UNREAD_INBOX_IDS_SQL)
                .bind(ws)
                .bind(user.id)
                .fetch_all(&state.pool)
                .await
                .map_err(|e| ApiError::internal("list unread inbox for mission clear", e))?
        };
        if !ids.is_empty() {
            sqlx::query(
                "INSERT INTO inbox_reads (user_id, item_id, read_at) \
                 SELECT $1::uuid, unnest($2::text[]), clock_timestamp() \
                 ON CONFLICT (user_id, item_id) DO UPDATE SET read_at = clock_timestamp()",
            )
            .bind(user.id)
            .bind(&ids)
            .execute(&state.pool)
            .await
            .map_err(|e| ApiError::internal("mark inbox read for mission clear", e))?;
        }
        out.inbox_cleared_ids = ids;
    }

    // 2. Pending PR push requests (decline only pending requests; never cancel staging/pushing).
    if req.push_request_ids.is_some() || scope == "all" || scope == "pushes" {
        let (target_set, _) =
            parse_mission_uuid_set(req.push_request_ids.as_deref(), "push_request_ids")?;
        if target_set.as_ref().is_none_or(|s| !s.is_empty()) {
            let pending_ids: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT p.id, p.state \
                 FROM push_requests p \
                 JOIN chat_sessions c ON c.id = p.chat_id \
                 WHERE p.workspace_id = $1 AND p.user_id = $2 \
                   AND p.state IN ('staging', 'pending', 'pushing') \
                 ORDER BY p.created_at DESC, p.id DESC \
                 LIMIT 100",
            )
            .bind(ws)
            .bind(user.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list pending push requests", e))?;

            for (row_id, row_state) in pending_ids {
                if row_state != "pending" {
                    continue;
                }
                if let Some(ref set) = target_set
                    && !set.contains(&row_id)
                {
                    continue;
                }
                let declined: Option<PushRequest> = sqlx::query_as(
                    "UPDATE push_requests SET state = 'declined', decided_at = now() \
                     WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND state = 'pending' \
                     RETURNING *",
                )
                .bind(row_id)
                .bind(ws)
                .bind(user.id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal("decline push request", e))?;

                let Some(declined) = declined else {
                    continue;
                };

                let token = reveal_github_token(&state.pool, ws).await?;
                if !token.is_empty() {
                    let base_url = std::env::var("GITHUB_API_URL").unwrap_or_default();
                    let gh = if base_url.trim().is_empty() {
                        PushReqGitHub::new(token)
                    } else {
                        PushReqGitHub::with_base_url(base_url, token)
                    };
                    pushreq::discard(&gh, &declined).await;
                }

                if let Ok(mut conn) = state.pool.acquire().await
                    && let Err(err) =
                        sync_coordinator_child_state(&mut conn, declined.chat_id).await
                {
                    tracing::warn!(
                        chat = %declined.chat_id,
                        err = %err,
                        "sync coordinator child state after mission clear push decline"
                    );
                }
                out.push_requests_declined += 1;
            }
        }
    }

    // 3. Pending Knowledge reviews (dismiss without modifying page content).
    if req.knowledge_review_ids.is_some() || scope == "all" || scope == "knowledge" {
        let (target_set, _) =
            parse_mission_uuid_set(req.knowledge_review_ids.as_deref(), "knowledge_review_ids")?;
        if target_set.as_ref().is_none_or(|s| !s.is_empty()) {
            let pool_clone = state.pool.clone();
            let blobs_clone = Arc::clone(&state.blobs);
            let bucket_clone = state.artifact_bucket.to_string();
            let user_id = user.id;
            let reviews: Vec<PendingKnowledgeReviewRow> = sqlx::query_as(
                "SELECT v.id, v.artifact_id, v.state, v.review_state, v.changes \
                 FROM artifact_versions v \
                 JOIN artifacts a ON a.id = v.artifact_id \
                 WHERE a.workspace_id = $1 \
                   AND a.type = 'note' \
                   AND a.audience <> 'agent' \
                   AND artifact_visible(a.audience, a.owner_user_id, $2::uuid) \
                   AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending')) \
                 ORDER BY v.created_at DESC, v.id DESC \
                 LIMIT 100",
            )
            .bind(ws)
            .bind(user_id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list pending knowledge reviews", e))?;

            let handle = tokio::runtime::Handle::current();
            let dismissed = tokio::task::spawn_blocking(move || {
                let local = tokio::task::LocalSet::new();
                handle.block_on(local.run_until(async move {
                    let wiki_svc = WikiService::new(
                        pool_clone.clone(),
                        artifacts::Service {
                            pool: pool_clone.clone(),
                            blobs: Some(blobs_clone),
                            bucket: bucket_clone,
                        },
                    );
                    let mut count = 0usize;
                    for rv in reviews {
                        if let Some(ref set) = target_set
                            && !set.contains(&rv.id)
                        {
                            continue;
                        }
                        let changes: Vec<PageChange> = if rv.changes.is_null() {
                            Vec::new()
                        } else {
                            serde_json::from_value(rv.changes.clone()).unwrap_or_default()
                        };
                        let mut pending_indices = Vec::new();
                        for (i, c) in changes.iter().enumerate() {
                            if c.state.eq_ignore_ascii_case("pending") || c.state.is_empty() {
                                let idx = if c.index == 0 && i > 0 {
                                    i32::try_from(i).unwrap_or(c.index)
                                } else {
                                    c.index
                                };
                                pending_indices.push(idx);
                            }
                        }

                        if !pending_indices.is_empty() {
                            let accept = rv.state == PUBLISHED;
                            let decisions: Vec<ReviewDecision> = pending_indices
                                .into_iter()
                                .map(|index| ReviewDecision {
                                    index,
                                    accept,
                                    reason: String::new(),
                                })
                                .collect();
                            match wiki_svc
                                .resolve_changes(ws, user_id, rv.artifact_id, rv.id, &decisions)
                                .await
                            {
                                Ok(_) => count += 1,
                                Err(AppError::Conflict { .. }) => continue,
                                Err(err) => return Err(ApiError::from(err)),
                            }
                        } else if rv.state == SUGGESTED {
                            match wiki_svc.decide_suggestion(ws, user_id, rv.id, false).await {
                                Ok(_) => count += 1,
                                Err(AppError::Conflict { .. }) => continue,
                                Err(err) => return Err(ApiError::from(err)),
                            }
                        } else if rv.state == PUBLISHED
                            && rv.review_state.as_deref() == Some("pending")
                        {
                            sqlx::query(
                                "UPDATE artifact_versions v SET changes = $1, review_state = 'approved' \
                                 FROM artifacts a \
                                 WHERE v.id = $2 AND a.id = v.artifact_id \
                                   AND a.workspace_id = $3 \
                                   AND artifact_visible(a.audience, a.owner_user_id, $4::uuid)",
                            )
                            .bind(&rv.changes)
                            .bind(rv.id)
                            .bind(ws)
                            .bind(user_id)
                            .execute(&pool_clone)
                            .await
                            .map_err(|e| {
                                ApiError::internal("approve pending knowledge review", e)
                            })?;
                            count += 1;
                        }
                    }
                    Ok::<usize, ApiError>(count)
                }))
            })
            .await
            .map_err(|e| ApiError::internal("dismiss knowledge reviews task", e))??;
            out.knowledge_reviews_dismissed += dismissed;
        }
    }

    // 4. Mail Butler triage log entries (dismiss from Mission Control, preserving history).
    if req.mail_triage_ids.is_some() || scope == "all" || scope == "mail" {
        let (_, list) = parse_mission_uuid_set(req.mail_triage_ids.as_deref(), "mail_triage_ids")?;
        let mail_svc = MailService::new(state.pool.clone(), secret_box_from_env()?);
        let cleared = mail_svc
            .clear_triage_log(ws, user.id, &list, req.mail_triage_ids.is_some())
            .await?;
        out.mail_triage_cleared_ids = cleared.into_iter().map(|id| id.to_string()).collect();
    }

    out.cleared_total = out.inbox_cleared_ids.len()
        + out.push_requests_declined
        + out.knowledge_reviews_dismissed
        + out.mail_triage_cleared_ids.len();

    Ok(no_store_json(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// 2. Dock Chats (`server/internal/httpapi/dock_chats.go`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct DockChatsQuery {
    #[serde(default)]
    scope: String,
}

#[derive(Debug, Deserialize)]
struct AddDockChatBody {
    scope: String,
    chat_id: Uuid,
}

#[derive(Debug, Serialize)]
struct AgentRefDto {
    id: Uuid,
    name: String,
    handle: String,
    color_index: i32,
}

#[derive(Debug, Clone, Serialize)]
struct PersonaCapabilitiesDto {
    code: bool,
    images: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    personas: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    svg: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connectors: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct PersonaSummaryDto {
    id: Uuid,
    name: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_character: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capabilities: Option<PersonaCapabilitiesDto>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatRepositoryDto {
    repo_url: String,
    directory: String,
    work_branches: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatSpaceRefDto {
    id: Uuid,
    name: String,
    color: String,
    space_memory: bool,
    source_count: i32,
    has_instructions: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ChatScheduledTaskSummaryDto {
    id: Uuid,
    name: String,
    enabled: bool,
    frequency: String,
    weekdays: Vec<i32>,
    month_day: i32,
    at_time: String,
    timezone: String,
    cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_run_at: Option<DateTime<Utc>>,
    fresh_chat_per_run: bool,
    fresh_context_per_run: bool,
    revision: i32,
    is_persistent_thread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_error: Option<String>,
}

#[derive(Debug, Serialize)]
struct ChatSessionDto {
    id: Uuid,
    title: String,
    agent: AgentRefDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    participants: Option<Vec<PersonaSummaryDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker: Option<PersonaSummaryDto>,
    harness: String,
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_model: Option<bool>,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_run_id: Option<Uuid>,
    archived: bool,
    revision: i32,
    message_count: i32,
    unread: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repositories: Option<Vec<ChatRepositoryDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_repo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_branches: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temporary: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_coordinator_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_coordinator: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_resolution_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_budget_cap: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens_used: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_paused_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    second_opinion: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_focus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_rollover_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effective_auto_rollover_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space: Option<ChatSpaceRefDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_task: Option<ChatScheduledTaskSummaryDto>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message_at: Option<DateTime<Utc>>,
}

fn to_persona_summary(p: &Persona) -> PersonaSummaryDto {
    let avatar_url = p
        .avatar_key
        .as_ref()
        .map(|_| format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision));
    let has_character = p.character_svg.as_ref().map(|_| true);
    PersonaSummaryDto {
        id: p.id,
        name: p.name.clone(),
        color: p.color.clone(),
        avatar_url,
        has_character,
        capabilities: Some(PersonaCapabilitiesDto {
            code: p.can_code,
            images: p.can_generate_images,
            image_engine: Some(p.image_engine.clone()),
            personas: Some(p.can_create_personas),
            svg: Some(p.can_create_svgs),
            workflows: Some(p.can_create_workflows),
            connectors: Some(p.can_create_connectors),
        }),
    }
}

async fn to_dock_chats(
    state: &AppState,
    user: &User,
    chats: &[ChatSession],
) -> Result<Vec<ChatSessionDto>, ApiError> {
    if chats.is_empty() {
        return Ok(Vec::new());
    }
    let pool = &state.pool;
    let ws = user.workspace_id;
    let ids: Vec<Uuid> = chats.iter().map(|c| c.id).collect();

    let ws_default_rollover = q_runner::workspace_default_auto_rollover(pool, ws)
        .await
        .map_err(|e| ApiError::internal("workspace default auto rollover", e))?
        .flatten();

    let agent_map: HashMap<Uuid, AgentRefDto> = agent_store::list_all_agents(pool, ws)
        .await
        .map_err(|e| ApiError::internal("list all agents", e))?
        .into_iter()
        .map(|a| {
            (
                a.id,
                AgentRefDto {
                    id: a.id,
                    name: a.name,
                    handle: a.handle,
                    color_index: a.color_index,
                },
            )
        })
        .collect();

    let joined_rows = q_chat::chat_participants(pool, &ids)
        .await
        .map_err(|e| ApiError::internal("chat participants", e))?;
    let mut participants_by_chat: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut persona_id_set = HashSet::new();
    for c in chats {
        if let Some(pid) = c.persona_id {
            persona_id_set.insert(pid);
        }
        if let Some(pid) = c.speaker_persona_id {
            persona_id_set.insert(pid);
        }
    }
    for j in joined_rows {
        persona_id_set.insert(j.persona_id);
        participants_by_chat
            .entry(j.chat_id)
            .or_default()
            .push(j.persona_id);
    }

    let persona_map: HashMap<Uuid, Persona> = if persona_id_set.is_empty() {
        HashMap::new()
    } else {
        let pids: Vec<Uuid> = persona_id_set.into_iter().collect();
        sqlx::query_as::<_, Persona>(
            "SELECT * FROM personas \
             WHERE id = ANY($1::uuid[]) AND workspace_id = $2 \
               AND (user_id IS NULL OR user_id = $3)",
        )
        .bind(&pids)
        .bind(ws)
        .bind(user.id)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal("personas by ids", e))?
        .into_iter()
        .map(|p| (p.id, p))
        .collect()
    };

    let count_map: HashMap<Uuid, (i32, i32)> = q_chat::chat_message_counts(pool, &ids)
        .await
        .map_err(|e| ApiError::internal("chat message counts", e))?
        .into_iter()
        .map(|r| (r.session_id, (r.n, r.unread)))
        .collect();

    let space_ids: Vec<Uuid> = chats
        .iter()
        .filter_map(|c| c.space_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut space_map = HashMap::new();
    if !space_ids.is_empty() {
        let sp_rows = q_spaces::chat_spaces_by_ids(pool, &space_ids, ws, user.id)
            .await
            .map_err(|e| ApiError::internal("chat spaces by ids", e))?;
        let stats_map: HashMap<Uuid, i32> = q_spaces::chat_space_stats(pool, &space_ids)
            .await
            .map_err(|e| ApiError::internal("chat space stats", e))?
            .into_iter()
            .map(|st| (st.id, st.source_count))
            .collect();
        for sp in sp_rows {
            let source_count = stats_map.get(&sp.id).copied().unwrap_or(0);
            space_map.insert(sp.id, (sp, source_count));
        }
    }

    let token_map: HashMap<Uuid, i64> = q_coord::chat_tokens_by_chat_ids(pool, &ids)
        .await
        .map_err(|e| ApiError::internal("chat tokens by chat ids", e))?
        .into_iter()
        .map(|r| (r.chat_id, r.total_tokens))
        .collect();

    let run_ids: Vec<Uuid> = chats.iter().filter_map(|c| c.current_run_id).collect();
    let (ws_path_map, ctx_tok_map) = if run_ids.is_empty() {
        (HashMap::new(), HashMap::new())
    } else {
        let paths: HashMap<Uuid, String> = q_runner::run_workspace_host_paths(pool, &run_ids)
            .await
            .map_err(|e| ApiError::internal("run workspace host paths", e))?
            .into_iter()
            .map(|r| (r.id, r.path))
            .collect();
        let toks: HashMap<Uuid, i64> = q_runner::run_context_tokens(pool, &run_ids)
            .await
            .map_err(|e| ApiError::internal("run context tokens", e))?
            .into_iter()
            .filter(|r| r.context_tokens > 0)
            .map(|r| (r.id, r.context_tokens))
            .collect();
        (paths, toks)
    };

    let failed_ids: Vec<Uuid> = chats
        .iter()
        .filter(|c| c.state == "failed")
        .map(|c| c.id)
        .collect();
    let err_map: HashMap<Uuid, String> = if failed_ids.is_empty() {
        HashMap::new()
    } else {
        q_chat::chat_last_errors(pool, &failed_ids)
            .await
            .map_err(|e| ApiError::internal("chat last errors", e))?
            .into_iter()
            .map(|e| (e.session_id, e.body_md))
            .collect()
    };

    let repo_rows: Vec<StoreChatRepository> = sqlx::query_as(
        "SELECT * FROM chat_repositories WHERE chat_id = ANY($1::uuid[]) ORDER BY chat_id, directory",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal("chat repositories for dock chats", e))?;
    let mut repos_by_chat: HashMap<Uuid, Vec<ChatRepositoryDto>> = HashMap::new();
    for r in repo_rows {
        repos_by_chat
            .entry(r.chat_id)
            .or_default()
            .push(ChatRepositoryDto {
                repo_url: r.repo_url,
                directory: r.directory,
                work_branches: r.work_branches,
            });
    }

    let sched_map: HashMap<Uuid, ChatScheduledTaskSummaryDto> =
        q_sched::scheduled_tasks_for_chats(pool, ws, user.id, &ids)
            .await
            .map_err(|e| ApiError::internal("scheduled tasks for dock chats", e))?
            .into_iter()
            .map(|sr| {
                let last_run_state =
                    (!sr.last_run_state.is_empty()).then(|| sr.last_run_state.clone());
                let last_run_at = last_run_state.as_ref().map(|_| sr.last_run_at);
                let last_run_error =
                    (!sr.last_run_error.is_empty()).then(|| sr.last_run_error.clone());
                (
                    sr.chat_id,
                    ChatScheduledTaskSummaryDto {
                        id: sr.id,
                        name: sr.name,
                        enabled: sr.enabled,
                        frequency: sr.frequency,
                        weekdays: sr.weekdays,
                        month_day: sr.month_day,
                        at_time: sr.at_time,
                        timezone: sr.timezone,
                        cron: sr.cron,
                        next_run_at: sr.next_run_at,
                        fresh_chat_per_run: sr.fresh_chat_per_run,
                        fresh_context_per_run: sr.fresh_context_per_run,
                        revision: sr.revision,
                        is_persistent_thread: sr.is_persistent_thread,
                        last_run_state,
                        last_run_at,
                        last_run_error,
                    },
                )
            })
            .collect();

    let user_emails = UserEmails {
        email: &user.email,
        extra_emails: &user.extra_emails,
    };

    let mut out = Vec::with_capacity(chats.len());
    for c in chats {
        let agent = agent_map
            .get(&c.agent_id)
            .map(|a| AgentRefDto {
                id: a.id,
                name: a.name.clone(),
                handle: a.handle.clone(),
                color_index: a.color_index,
            })
            .unwrap_or(AgentRefDto {
                id: c.agent_id,
                name: String::new(),
                handle: String::new(),
                color_index: 0,
            });
        let persona = c
            .persona_id
            .and_then(|pid| persona_map.get(&pid))
            .map(to_persona_summary);
        let mut participants = Vec::new();
        if let Some(p) = &persona {
            participants.push(p.clone());
        }
        if let Some(pids) = participants_by_chat.get(&c.id) {
            for pid in pids {
                if c.persona_id != Some(*pid)
                    && let Some(p) = persona_map.get(pid)
                {
                    participants.push(to_persona_summary(p));
                }
            }
        }
        let speaker = match c.speaker_persona_id {
            Some(sid) => persona_map.get(&sid).map(to_persona_summary),
            None => persona.clone(),
        };
        let (message_count, unread) = count_map.get(&c.id).copied().unwrap_or((0, 0));
        let (space, is_coordinator) = match c.space_id.and_then(|sid| space_map.get(&sid)) {
            Some((sp, source_count)) => (
                Some(ChatSpaceRefDto {
                    id: sp.id,
                    name: sp.name.clone(),
                    color: sp.color.clone(),
                    space_memory: sp.space_memory,
                    source_count: *source_count,
                    has_instructions: !sp.instructions.trim().is_empty(),
                }),
                (sp.coordinator_chat_id == Some(c.id)).then_some(true),
            ),
            None => (None, None),
        };
        let tokens_used = if c.parent_coordinator_chat_id.is_some() || c.token_budget_cap.is_some()
        {
            Some(token_map.get(&c.id).copied().unwrap_or(0))
        } else {
            None
        };
        let workspace_path = c
            .current_run_id
            .and_then(|rid| ws_path_map.get(&rid).cloned());
        let context_tokens = c
            .current_run_id
            .and_then(|rid| ctx_tok_map.get(&rid).copied());
        let repositories = repos_by_chat.remove(&c.id).unwrap_or_default();
        let (work_branches, commit_email) = if c.repo_url.is_some() {
            let ce = c
                .commit_email
                .as_deref()
                .and_then(|e| user_emails.own(e))
                .map(str::to_owned);
            (Some(c.work_branches.clone()), ce)
        } else {
            (None, None)
        };
        let eff_rollover = effective_chat_auto_rollover_with_workspace(
            c,
            ws_default_rollover,
            state.runs.rollover_context_tokens,
        );

        out.push(ChatSessionDto {
            id: c.id,
            title: c.title.clone(),
            agent,
            persona,
            participants: Some(participants),
            speaker,
            harness: c.harness.clone(),
            model: c.model.clone(),
            effort: (!c.effort.is_empty()).then(|| c.effort.clone()),
            auto_model: c.auto_model.then_some(true),
            state: c.state.clone(),
            current_run_id: c.current_run_id,
            archived: c.archived,
            revision: c.revision,
            message_count,
            unread,
            repo_url: c.repo_url.clone(),
            repositories: Some(repositories),
            pending_repo_url: c.pending_repo_url.clone(),
            work_branches,
            commit_email,
            temporary: c.temporary.then_some(true),
            parent_chat_id: c.parent_chat_id,
            parent_coordinator_chat_id: c.parent_coordinator_chat_id,
            anchor_message_id: c.anchor_message_id,
            is_coordinator,
            coordinator_state: c.coordinator_state.clone(),
            coordinator_brief: c.coordinator_brief.clone(),
            coordinator_tier: c.coordinator_tier.clone(),
            coordinator_resolution_note: c.coordinator_resolution_note.clone(),
            token_budget_cap: c.token_budget_cap,
            tokens_used,
            budget_paused_reason: c.budget_paused_reason.clone(),
            second_opinion: c.second_opinion.then_some(true),
            workspace_path,
            context_tokens,
            compact_pending: c.compact_pending.then_some(true),
            compact_focus: (!c.compact_focus.is_empty()).then(|| c.compact_focus.clone()),
            auto_rollover_tokens: c.auto_rollover_tokens,
            effective_auto_rollover_tokens: Some(eff_rollover),
            forked_from_chat_id: c.forked_from_chat_id,
            forked_from_message_id: c.forked_from_message_id,
            error: err_map.get(&c.id).cloned(),
            space,
            scheduled_task: sched_map.get(&c.id).cloned(),
            created_at: c.created_at,
            updated_at: c.updated_at,
            last_message_at: c.last_message_at,
        });
    }
    Ok(out)
}

/// `GET /api/v1/dock-chats?scope=...`
async fn list_dock_chats(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<DockChatsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    if !valid_dock_scope(&q.scope) {
        return Err(ApiError::from(AppError::invalid(
            "scope",
            "use page:<id> or app:<name>",
        )));
    }
    let rows: Vec<ChatSession> = sqlx::query_as(
        "SELECT c.* \
         FROM dock_chats d \
         JOIN chat_sessions c ON c.id = d.chat_id \
         WHERE d.workspace_id = $1 AND d.user_id = $2 AND d.scope = $3 \
           AND c.workspace_id = $1 AND c.created_by = $2 AND NOT c.archived \
         ORDER BY COALESCE(c.last_message_at, d.attached_at) DESC, c.id DESC \
         LIMIT 50",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&q.scope)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list dock chats", e))?;

    let items = to_dock_chats(&state, user, &rows).await?;
    Ok(no_store_json(StatusCode::OK, &json!({ "chats": items })))
}

/// `POST /api/v1/dock-chats`
async fn add_dock_chat(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let bytes = to_bytes(body, JSON_BODY_LIMIT)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "request body too large")))?;
    let req: AddDockChatBody = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON")))?;

    if !valid_dock_scope(&req.scope) {
        return Err(ApiError::from(AppError::invalid(
            "scope",
            "use page:<id> or app:<name>",
        )));
    }

    let chat: Option<ChatSession> =
        sqlx::query_as("SELECT * FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(req.chat_id)
            .bind(user.workspace_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat session for dock", e))?;

    let Some(chat) = chat.filter(|c| c.created_by == user.id) else {
        return Err(ApiError::from(AppError::NotFound));
    };

    sqlx::query(
        "INSERT INTO dock_chats (workspace_id, user_id, scope, chat_id) \
         SELECT c.workspace_id, c.created_by, $3, c.id FROM chat_sessions c \
         WHERE c.id = $4 AND c.workspace_id = $1 AND c.created_by = $2 \
         ON CONFLICT (user_id, scope, chat_id) DO UPDATE SET attached_at = now()",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&req.scope)
    .bind(chat.id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("add dock chat", e))?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// 3. Runtime Doctor (`server/internal/httpapi/doctor.go`)
// ---------------------------------------------------------------------------

/// Adapter implementing `vesper_runner::doctor::BridgeInspector` over
/// `vesper_comms::msgbridge::Service`.
struct MsgBridgeInspector {
    svc: Arc<MsgBridgeService>,
}

impl BridgeInspector for MsgBridgeInspector {
    fn get_config(&self, ws_id: Uuid) -> BoxFuture<'_, Result<BridgeConfigSummary, String>> {
        Box::pin(async move {
            let cfg = self
                .svc
                .get_config(ws_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(BridgeConfigSummary {
                enabled: cfg.enabled,
                transport: cfg.transport,
                allowlisted_count: cfg.allowlisted_senders.len(),
            })
        })
    }

    fn health(&self) -> BoxFuture<'_, Vec<BridgeTransportHealth>> {
        Box::pin(async move {
            self.svc
                .health()
                .into_iter()
                .map(|h| BridgeTransportHealth {
                    name: h.name,
                    available: h.available,
                    detail: h.detail,
                })
                .collect()
        })
    }

    fn sync_needs_you(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.svc.sync_needs_you().await.map_err(|e| e.to_string()) })
    }
}

fn doctor_service(state: &AppState) -> doctor::Service {
    let bridge = state
        .msg_bridge
        .clone()
        .unwrap_or_else(|| Arc::new(MsgBridgeService::new(Some(state.pool.clone()), Vec::new())));
    let inspector: Arc<dyn BridgeInspector> = Arc::new(MsgBridgeInspector { svc: bridge });
    let hb = Arc::new(HeartbeatService::new(Some(state.pool.clone()), None));
    doctor::Service::new(Some(state.pool.clone()), Some(inspector), Some(hb))
}

/// `GET /api/v1/doctor`
async fn run_doctor(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let report = doctor_service(&state).run(user.workspace_id).await;
    Ok(json_response(StatusCode::OK, &report))
}

#[derive(Debug, Deserialize)]
struct DoctorRepairBody {
    #[serde(default)]
    action: String,
}

/// `POST /api/v1/doctor/repair`
async fn repair_doctor(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let bytes = to_bytes(body, DOCTOR_REPAIR_BODY_LIMIT)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON")))?;
    let req: DoctorRepairBody = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON")))?;

    match doctor_service(&state)
        .repair(user.workspace_id, &req.action)
        .await
    {
        Ok((report, message)) => Ok(json_response(
            StatusCode::OK,
            &json!({
                "message": message,
                "report": report,
            }),
        )),
        Err(err) => Err(ApiError::from(AppError::invalid("action", err.to_string()))),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn route_list_has_6_unique_entries() {
        assert_eq!(ROUTES.len(), 6);
        let set: HashSet<_> = ROUTES.iter().copied().collect();
        assert_eq!(set.len(), 6);
        let _r = router();
    }

    #[test]
    fn dock_scope_validation_matches_go_regex() {
        // Valid page scopes (36 lowercase hex/hyphen chars).
        assert!(valid_dock_scope(
            "page:01950f7b-1234-7000-8000-0123456789ab"
        ));
        assert!(valid_dock_scope(
            "page:00000000-0000-0000-0000-000000000000"
        ));
        // Invalid page scopes.
        assert!(!valid_dock_scope("page:"));
        assert!(!valid_dock_scope("page:not-a-uuid"));
        assert!(!valid_dock_scope(
            "page:01950F7B-1234-7000-8000-0123456789AB" // uppercase disallowed
        ));
        assert!(!valid_dock_scope(
            "page:01950f7b-1234-7000-8000-0123456789ab-extra"
        ));

        // Valid app scopes.
        assert!(valid_dock_scope("app:mail"));
        assert!(valid_dock_scope("app:custom:my-app_1"));
        assert!(valid_dock_scope("app:0"));
        let max_app = format!("app:{}", "a".repeat(64));
        assert!(valid_dock_scope(&max_app));

        // Invalid app scopes.
        assert!(!valid_dock_scope("app:"));
        assert!(!valid_dock_scope("app:-leading-dash"));
        assert!(!valid_dock_scope("app:_leading-underscore"));
        assert!(!valid_dock_scope("app:Upper"));
        assert!(!valid_dock_scope("app:has space"));
        let too_long = format!("app:{}", "a".repeat(65));
        assert!(!valid_dock_scope(&too_long));
        assert!(!valid_dock_scope("other:thing"));
        assert!(!valid_dock_scope(""));
    }

    #[test]
    fn parse_mission_uuid_set_deduplicates_and_rejects_bad_uuid() {
        let id = Uuid::now_v7().to_string();
        let raw = vec![id.clone(), format!(" {id} ")];
        let (set, list) = parse_mission_uuid_set(Some(&raw), "push_request_ids").unwrap();
        assert_eq!(set.unwrap().len(), 1);
        assert_eq!(list.len(), 1);

        let bad = vec!["not-a-uuid".to_owned()];
        assert!(parse_mission_uuid_set(Some(&bad), "push_request_ids").is_err());
    }

    #[test]
    fn validate_inbox_ids_rejects_empty_and_deduplicates() {
        let raw = vec!["approval:1".to_owned(), " approval:1 ".to_owned()];
        let out = validate_inbox_ids(&raw).unwrap();
        assert_eq!(out, vec!["approval:1"]);

        assert!(validate_inbox_ids(&["   ".to_owned()]).is_err());
    }
}
