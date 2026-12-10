//! Knowledge folders, page controls, reviews, templates, network, assets, attachments, headings, imports and wiki export/import/citations (Go `knowledge.go`, `knowledge_assets.go`, `knowledge_imports.go`, `wiki.go`).
//!
//! `POST /knowledge/assets` and `POST /knowledge/imports` live in
//! `knowledge.rs`; this router adds only their `GET` side (axum merges the
//! method routers of one path).

use std::collections::{BTreeMap, HashMap};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_knowledge::artifacts::{Service as ArtifactService, decode_properties};
use vesper_knowledge::wiki::assets::{ATTACHMENT_FOLDER, attachment_folder_path};
use vesper_knowledge::wiki::capture::TEMPLATE_SET;
use vesper_knowledge::wiki::embeds::{attachment_ref, resolve_page_embeds};
use vesper_knowledge::wiki::folders::FolderScope;
use vesper_knowledge::wiki::pages::{open_page, page_kind, page_url};
use vesper_knowledge::wiki::{Service as WikiService, open_page as open_wiki_page};
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 4 << 20;
/// Go reads at most `50<<20+1` bytes of the vault file; the form around it
/// needs a little room.
const MAX_IMPORT_BODY: usize = (50 << 20) + (1 << 20);

type Handled = Result<Response, ApiError>;

/// `(page id, title, path, audience, level, anchor, heading, position)`.
type HeadingRow = (
    Uuid,
    String,
    Option<String>,
    String,
    i32,
    String,
    String,
    i32,
);

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/knowledge/folders/move",
            post(move_knowledge_folder),
        )
        .route(
            "/api/v1/knowledge/folders/delete",
            post(delete_knowledge_folder),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/controls",
            put(set_knowledge_page_controls),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/chat",
            put(set_knowledge_page_chat),
        )
        .route("/api/v1/knowledge/reviews", get(list_knowledge_reviews))
        .route("/api/v1/knowledge/templates", get(list_knowledge_templates))
        .route("/api/v1/knowledge/legacy", get(get_knowledge_legacy))
        .route("/api/v1/knowledge/network", get(get_knowledge_network))
        .route("/api/v1/knowledge/assets", get(suggest_knowledge_images))
        .route(
            "/api/v1/knowledge/attachments",
            get(list_knowledge_attachments),
        )
        .route("/api/v1/knowledge/headings", get(list_knowledge_headings))
        .route("/api/v1/knowledge/imports", get(list_knowledge_imports))
        .route("/api/v1/knowledge/imports/{id}", get(get_knowledge_import))
        .route(
            "/api/v1/knowledge/imports/{id}/confirm",
            post(confirm_knowledge_import),
        )
        .route(
            "/api/v1/knowledge/imports/{id}/cancel",
            post(cancel_knowledge_import),
        )
        .route(
            "/api/v1/wiki/canvas-pages/{canvas_id}",
            get(get_wiki_canvas_page),
        )
        .route("/api/v1/wiki/export", get(export_wiki))
        .route("/api/v1/wiki/import", post(import_wiki))
        .route("/api/v1/wiki/pages/{id}/citations", get(get_wiki_citations))
}

// ---------------------------------------------------------------------------
// Helpers (copied from knowledge.rs, which keeps them private)
// ---------------------------------------------------------------------------

pub(crate) async fn run_local<F, Fut, T>(f: F) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    T: Send + 'static,
{
    // spawn_blocking starts a new task, so carry the request's knowledge
    // viewer (a task-local) across explicitly.
    let viewer = pageview::from();
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(pageview::with(viewer, f())))
    })
    .await
    {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

pub(crate) fn wiki_service(state: &AppState) -> WikiService {
    WikiService::new(
        state.pool.clone(),
        ArtifactService {
            pool: state.pool.clone(),
            blobs: Some(std::sync::Arc::clone(&state.blobs)),
            bucket: ARTIFACT_BUCKET.to_owned(),
        },
    )
}

pub(crate) fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("{field}: must be a UUID"),
            field,
        )
    })
}

/// Go's `knowledgeJSON`: one JSON object, unknown fields rejected.
pub(crate) async fn decode_json<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("body: invalid JSON: {e}"),
            "body",
        )
    })
}

fn dbe(e: sqlx::Error) -> AppError {
    match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        e => AppError::internal(e),
    }
}

fn dbx(e: sqlx::Error) -> ApiError {
    ApiError::from(dbe(e))
}

/// A JSON response with the `Cache-Control` Go sets on it.
pub(crate) fn cached(
    status: StatusCode,
    value: &impl serde::Serialize,
    cache: &'static str,
) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    resp
}

pub(crate) fn no_store(value: &impl serde::Serialize) -> Response {
    cached(StatusCode::OK, value, "no-store")
}

fn private_no_store(value: &impl serde::Serialize) -> Response {
    cached(StatusCode::OK, value, "private, no-store")
}

fn flag(q: &HashMap<String, String>, key: &str) -> bool {
    q.get(key).is_some_and(|v| v == "true")
}

fn trimmed(q: &HashMap<String, String>, key: &str) -> String {
    q.get(key).map(|s| s.trim().to_owned()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Knowledge page detail (Go `Server.knowledgePage`), returned by controls/chat
// ---------------------------------------------------------------------------

pub(crate) async fn knowledge_page(pool: &PgPool, ws: Uuid, id: Uuid) -> Result<Value, AppError> {
    let mut conn = pool.acquire().await.map_err(dbe)?;
    let viewer = pageview::from().user_id;
    let (a, v) = open_page(&mut conn, ws, &id.to_string()).await?;
    let embeds =
        resolve_page_embeds(&mut conn, ws, a.id, v.body_md.as_deref().unwrap_or("")).await?;

    let reviews = sqlx::query(
        "SELECT v.id, v.state, v.review_state, v.changes, v.created_by_id, v.created_at
FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id
WHERE a.id = $1 AND a.workspace_id = $2
AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending'))
ORDER BY v.seq",
    )
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_all(&mut *conn)
    .await
    .map_err(dbe)?;
    let review_rows: Vec<Value> = reviews
        .iter()
        .map(|r| {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "state": r.try_get::<String, _>("state")?,
                "review_state": r.try_get::<Option<String>, _>("review_state")?,
                "changes": r.try_get::<Value, _>("changes")?,
                "author_id": r.try_get::<Uuid, _>("created_by_id")?,
                "created_at": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(dbe)?;

    let versions = sqlx::query(
        "SELECT id, seq, label, note, created_by_type, created_by_id, created_at
FROM artifact_versions WHERE artifact_id = $1
AND EXISTS (SELECT 1 FROM artifacts a WHERE a.id = artifact_id AND artifact_visible(a.audience, a.owner_user_id, $2::uuid))
AND state = 'published' AND label <> 'suggestion' ORDER BY seq DESC",
    )
    .bind(id)
    .bind(viewer)
    .fetch_all(&mut *conn)
    .await
    .map_err(dbe)?;
    let history: Vec<Value> = versions
        .iter()
        .map(|r| {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "seq": r.try_get::<i32, _>("seq")?,
                "label": r.try_get::<String, _>("label")?,
                "note": r.try_get::<String, _>("note")?,
                "author_type": r.try_get::<String, _>("created_by_type")?,
                "author_id": r.try_get::<Uuid, _>("created_by_id")?,
                "created_at": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(dbe)?;

    // The page's chat shows only to the person who owns it.
    let mut chat_id = a.chat_session_id;
    if let Some(cid) = chat_id {
        let owner: Option<Uuid> = sqlx::query_scalar(
            "SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
        )
        .bind(cid)
        .bind(ws)
        .fetch_optional(&mut *conn)
        .await
        .map_err(dbe)?;
        if owner.is_none() || owner != viewer {
            chat_id = None;
        }
    }

    let kind = if a.sheet_workbook_id.is_some() {
        "sheet".to_owned()
    } else if let Some(canvas) = a.canvas_id {
        let ck: String = sqlx::query_scalar("SELECT kind FROM chat_canvases WHERE id = $1")
            .bind(canvas)
            .fetch_one(&mut *conn)
            .await
            .map_err(dbe)?;
        page_kind(&ck).to_owned()
    } else {
        "document".to_owned()
    };

    Ok(json!({
        "id": a.id,
        "title": a.title,
        "path": a.path,
        "audience": a.audience,
        "kind": kind,
        "canvas_id": a.canvas_id,
        "sheet_workbook_id": a.sheet_workbook_id,
        "body_md": v.body_md,
        "word_count": v.word_count,
        "version_id": v.id,
        "seq": v.seq,
        "properties": decode_properties(&v.properties),
        "direct": a.persona_direct,
        "paused": a.persona_paused,
        "chat_id": chat_id,
        "embeds": embeds,
        "reviews": review_rows,
        "versions": history,
        "url": page_url(id, &a.title),
    }))
}

// ---------------------------------------------------------------------------
// Folders, controls, chat
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct MoveFolderReq {
    from: String,
    to: String,
    agent: bool,
}

/// Go `POST /api/v1/knowledge/folders/move`: `{"moved": [page ids]}`.
async fn move_knowledge_folder(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let req: MoveFolderReq = decode_json(body).await?;
    let moved = run_local(move || async move {
        wiki_service(&state)
            .move_folder(
                ws,
                uid,
                &FolderScope {
                    folder: req.from,
                    agent: req.agent,
                },
                &req.to,
            )
            .await
    })
    .await?;
    Ok(no_store(&json!({ "moved": moved })))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct DeleteFolderReq {
    folder: String,
    agent: bool,
}

/// Go `POST /api/v1/knowledge/folders/delete`: `{"deleted": [page ids]}`.
async fn delete_knowledge_folder(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let req: DeleteFolderReq = decode_json(body).await?;
    let deleted = run_local(move || async move {
        wiki_service(&state)
            .delete_folder(
                ws,
                uid,
                &FolderScope {
                    folder: req.folder,
                    agent: req.agent,
                },
            )
            .await
    })
    .await?;
    Ok(no_store(&json!({ "deleted": deleted })))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ControlsReq {
    direct: bool,
    paused: bool,
}

/// Go `PUT /api/v1/knowledge/pages/{id}/controls`: the updated page detail.
async fn set_knowledge_page_controls(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let id = parse_uuid(&id, "id")?;
    let req: ControlsReq = decode_json(body).await?;
    let page = run_local(move || async move {
        let updated = sqlx::query(
            "UPDATE artifacts SET persona_direct = $1, persona_paused = $2
WHERE id = $3 AND workspace_id = $4
AND artifact_visible(audience, owner_user_id, $5::uuid)",
        )
        .bind(req.direct)
        .bind(req.paused)
        .bind(id)
        .bind(ws)
        .bind(uid)
        .execute(&state.pool)
        .await
        .map_err(dbe)?;
        if updated.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        knowledge_page(&state.pool, ws, id).await
    })
    .await?;
    Ok(no_store(&page))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct PageChatReq {
    chat_id: Uuid,
}

/// Go `PUT /api/v1/knowledge/pages/{id}/chat`: attaches the caller's own chat
/// to the page and returns the page detail.
async fn set_knowledge_page_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let id = parse_uuid(&id, "id")?;
    let req: PageChatReq = decode_json(body).await?;
    let page = run_local(move || async move {
        let owner: Option<Uuid> = sqlx::query_scalar(
            "SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
        )
        .bind(req.chat_id)
        .bind(ws)
        .fetch_optional(&state.pool)
        .await
        .map_err(dbe)?;
        if owner != Some(uid) {
            return Err(AppError::NotFound);
        }
        // Go's SetPageChat: the page opens on this chat from now on, and its
        // dock lists it.
        sqlx::query(
            "WITH page AS (
  UPDATE artifacts a SET chat_session_id = $1::uuid
  WHERE a.id = $2::uuid AND a.workspace_id = $3::uuid
  AND artifact_visible(a.audience, a.owner_user_id, $4::uuid)
  RETURNING a.id, a.workspace_id
)
INSERT INTO dock_chats (workspace_id, user_id, scope, chat_id)
SELECT page.workspace_id, c.created_by, 'page:' || page.id, c.id
FROM page JOIN chat_sessions c ON c.id = $1::uuid AND c.workspace_id = page.workspace_id
ON CONFLICT (user_id, scope, chat_id) DO UPDATE SET attached_at = now()",
        )
        .bind(req.chat_id)
        .bind(id)
        .bind(ws)
        .bind(uid)
        .execute(&state.pool)
        .await
        .map_err(dbe)?;
        knowledge_page(&state.pool, ws, id).await
    })
    .await?;
    Ok(no_store(&page))
}

// ---------------------------------------------------------------------------
// Reviews, templates, legacy, network
// ---------------------------------------------------------------------------

/// Go `GET /api/v1/knowledge/reviews`: `{"reviews": [...]}`, newest first (100).
async fn list_knowledge_reviews(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT v.id, v.artifact_id, v.state, v.review_state, v.changes, v.created_by_id, v.created_at, v.note,
       a.title AS page_title, a.path AS page_path, a.audience AS page_audience
FROM artifact_versions v
JOIN artifacts a ON a.id = v.artifact_id
WHERE a.workspace_id = $1
  AND a.type = 'note'
  AND a.audience <> 'agent'
  AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
  AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending'))
ORDER BY v.created_at DESC, v.id DESC
LIMIT 100",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let reviews: Vec<Value> = rows
        .iter()
        .map(|r| {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "page_id": r.try_get::<Uuid, _>("artifact_id")?,
                "page_title": r.try_get::<String, _>("page_title")?,
                "page_path": r.try_get::<Option<String>, _>("page_path")?.unwrap_or_default(),
                "audience": r.try_get::<String, _>("page_audience")?,
                "state": r.try_get::<String, _>("state")?,
                "review_state": r.try_get::<Option<String>, _>("review_state")?,
                "changes": r.try_get::<Value, _>("changes")?,
                "note": r.try_get::<String, _>("note")?,
                "author_id": r.try_get::<Uuid, _>("created_by_id")?,
                "created_at": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(dbx)?;
    Ok(no_store(&json!({ "reviews": reviews })))
}

/// Go `GET /api/v1/knowledge/templates`: `{"templates": {name: body}}`.
async fn list_knowledge_templates() -> Handled {
    let templates: BTreeMap<&str, &str> = TEMPLATE_SET.iter().copied().collect();
    Ok(no_store(&json!({ "templates": templates })))
}

/// Go `url.PathUnescape`: `%XX` sequences only (`+` stays), invalid escapes fail.
fn path_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Go `legacyPage`: maps `/apps/docs/<canvas id>` or `/wiki/<page path>` to the
/// page that now holds it.
async fn legacy_page(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    path: &str,
) -> Result<Uuid, AppError> {
    if let Some(rest) = path.strip_prefix("/apps/docs/") {
        let canvas = Uuid::parse_str(rest.split('/').next().unwrap_or(""))
            .map_err(|_| AppError::NotFound)?;
        return sqlx::query_scalar(
            "SELECT a.id FROM doc_page_redirects d JOIN artifacts a ON a.id=d.artifact_id
WHERE d.canvas_id=$1 AND a.workspace_id=$2
AND artifact_visible(a.audience,a.owner_user_id,$3::uuid)",
        )
        .bind(canvas)
        .bind(ws)
        .bind(user)
        .fetch_one(conn)
        .await
        .map_err(dbe);
    }
    if let Some(rest) = path.strip_prefix("/wiki/").filter(|r| !r.is_empty()) {
        let page_path = path_unescape(rest)
            .ok_or_else(|| AppError::invalid("path", "is not a valid address"))?;
        let (a, _) = open_wiki_page(conn, ws, &page_path).await?;
        return Ok(a.id);
    }
    Err(AppError::invalid(
        "path",
        "must start with /apps/docs/ or /wiki/",
    ))
}

/// Go `GET /api/v1/knowledge/legacy`: `{"id", "url"}` of the page an old address now is.
async fn get_knowledge_legacy(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let path = q.get("path").cloned().unwrap_or_default();
    let out = run_local(move || async move {
        let mut conn = state.pool.acquire().await.map_err(dbe)?;
        let id = legacy_page(&mut conn, ws, uid, &path).await?;
        let (a, _) = open_wiki_page(&mut conn, ws, &id.to_string()).await?;
        Ok::<_, AppError>(json!({ "id": a.id, "url": page_url(a.id, &a.title) }))
    })
    .await?;
    Ok(no_store(&out))
}

/// Go `GET /api/v1/knowledge/network`: `{"nodes": [...], "links": [...]}`.
async fn get_knowledge_network(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let include_agent = flag(&q, "include_agent");
    let nodes: Vec<(Uuid, String, Option<String>, String)> = sqlx::query_as(
        "SELECT a.id, a.title, a.path, a.audience FROM artifacts a
WHERE a.workspace_id=$1 AND a.type='note'
AND artifact_visible(a.audience,a.owner_user_id,$2::uuid)
AND ($3::boolean OR a.audience<>'agent')
ORDER BY a.path LIMIT 20000",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(include_agent)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let links: Vec<(Uuid, String, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT l.source_id, l.target_kind, l.target_id, l.target_text FROM knowledge_links l
JOIN artifacts s ON s.id=l.source_id AND s.type='note'
LEFT JOIN artifacts t ON t.id=l.target_id
WHERE l.workspace_id=$1 AND l.source_kind='artifact'
AND artifact_visible(s.audience,s.owner_user_id,$2::uuid)
AND ($3::boolean OR s.audience<>'agent')
AND (l.target_kind='unresolved' OR (l.target_kind='artifact' AND t.type='note'
  AND artifact_visible(t.audience,t.owner_user_id,$2::uuid)
  AND ($3::boolean OR t.audience<>'agent')))
LIMIT 50000",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(include_agent)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;

    let nodes: Vec<Value> = nodes
        .into_iter()
        .map(|(id, title, path, audience)| {
            json!({ "id": id, "title": title, "path": path.unwrap_or_default(), "audience": audience })
        })
        .collect();
    let mut edges = Vec::new();
    for (source, kind, target, text) in links {
        if kind == "unresolved" {
            // Names a page that doesn't exist yet; omitted when empty, as in Go.
            let mut e = json!({ "source": source });
            if !text.is_empty() {
                e["unresolved"] = json!(text);
            }
            edges.push(e);
        } else if let Some(t) = target.filter(|t| *t != source) {
            edges.push(json!({ "source": source, "target": t }));
        }
    }
    Ok(no_store(&json!({ "nodes": nodes, "links": edges })))
}

// ---------------------------------------------------------------------------
// Assets, attachments, headings
// ---------------------------------------------------------------------------

/// Go `GET /api/v1/knowledge/assets`: `{"images": [{id, title, ref, content_type}]}`.
async fn suggest_knowledge_images(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT k.id, k.filename, k.content_type FROM knowledge_assets k
WHERE k.workspace_id=$1 AND k.content_type LIKE 'image/%'
AND strpos(lower(k.filename), lower($3::text)) > 0
AND (k.owner_user_id=$2::uuid OR EXISTS (
 SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id=r.version_id JOIN artifacts a ON a.id=v.artifact_id
 WHERE r.asset_id=k.id AND artifact_visible(a.audience,a.owner_user_id,$2::uuid)))
ORDER BY k.created_at DESC, k.id
LIMIT 12",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(trimmed(&q, "q"))
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let images: Vec<Value> = rows
        .into_iter()
        .map(|(id, filename, content_type)| {
            json!({
                "id": id.to_string(),
                "title": filename,
                "ref": attachment_ref(id, &filename),
                "content_type": content_type,
            })
        })
        .collect();
    Ok(private_no_store(&json!({ "images": images })))
}

/// Go `makeKnowledgeAttachmentDTO`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn attachment_dto(
    id: Uuid,
    owner: Uuid,
    viewer: Uuid,
    filename: &str,
    content_type: &str,
    size: i64,
    created: DateTime<Utc>,
    used_in: Vec<Value>,
) -> Value {
    json!({
        "id": id.to_string(),
        "filename": filename,
        "title": filename,
        "path": attachment_folder_path(filename),
        "ref": attachment_ref(id, filename),
        "url": format!("/api/v1/knowledge/assets/{id}"),
        "content_type": content_type,
        "size_bytes": size,
        "created_at": created.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "usage_count": used_in.len(),
        "used_in": used_in,
        "is_owner": owner == viewer,
    })
}

/// Go `ListKnowledgeAssetUsagesForAsset`: the pages (visible to `viewer`) that embed one asset.
pub(crate) async fn asset_usages(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
    asset: Uuid,
) -> Result<Vec<Value>, ApiError> {
    let rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT a.id AS page_id, a.title, a.path
FROM page_asset_refs r
JOIN artifacts a ON a.current_version_id = r.version_id
WHERE r.asset_id = $1 AND a.workspace_id = $2 AND a.type = 'note'
AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
ORDER BY a.title, a.id",
    )
    .bind(asset)
    .bind(ws)
    .bind(viewer)
    .fetch_all(pool)
    .await
    .map_err(dbx)?;
    Ok(rows
        .into_iter()
        .map(|(id, title, path)| {
            json!({ "id": id.to_string(), "title": title, "path": path.unwrap_or_default() })
        })
        .collect())
}

pub(crate) fn private_no_store_json(value: &impl serde::Serialize) -> Response {
    private_no_store(value)
}

/// Go `GET /api/v1/knowledge/attachments`: `{"folder", "attachments": [...]}`.
async fn list_knowledge_attachments(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let assets: Vec<(Uuid, Uuid, String, String, i64, DateTime<Utc>)> = sqlx::query_as(
        "SELECT k.id, k.owner_user_id, k.filename, k.content_type, k.size_bytes, k.created_at FROM knowledge_assets k
WHERE k.workspace_id=$1
AND ($3::text = '' OR strpos(lower(k.filename), lower($3::text)) > 0)
AND (k.owner_user_id=$2::uuid OR EXISTS (
 SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id=r.version_id JOIN artifacts a ON a.id=v.artifact_id
 WHERE r.asset_id=k.id AND artifact_visible(a.audience,a.owner_user_id,$2::uuid)))
ORDER BY k.created_at DESC, k.id
LIMIT 500",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(trimmed(&q, "q"))
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let usages: Vec<(Uuid, Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT r.asset_id, a.id AS page_id, a.title, a.path
FROM page_asset_refs r
JOIN artifacts a ON a.current_version_id = r.version_id
WHERE a.workspace_id = $1
AND a.type = 'note'
AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
ORDER BY a.title, a.id",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let mut used_by: HashMap<Uuid, Vec<Value>> = HashMap::new();
    for (asset, page, title, path) in usages {
        used_by.entry(asset).or_default().push(json!({
            "id": page.to_string(),
            "title": title,
            "path": path.unwrap_or_default(),
        }));
    }
    let attachments: Vec<Value> = assets
        .into_iter()
        .map(|(id, owner, filename, content_type, size, created)| {
            let used_in = used_by.remove(&id).unwrap_or_default();
            attachment_dto(
                id,
                owner,
                user.id,
                &filename,
                &content_type,
                size,
                created,
                used_in,
            )
        })
        .collect();
    Ok(private_no_store(&json!({
        "folder": ATTACHMENT_FOLDER,
        "attachments": attachments,
    })))
}

/// Go `GET /api/v1/knowledge/headings`: `{"headings": [...]}`.
async fn list_knowledge_headings(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let include_agent = q
        .get("include_agent")
        .is_some_and(|v| v == "true" || v == "1");
    let rows: Vec<HeadingRow> =
        sqlx::query_as(
            "SELECT a.id AS page_id, a.title AS page_title, a.path AS page_path, a.audience,
  s.level, s.anchor, s.heading, s.position
FROM artifact_sections s
JOIN artifacts a ON a.current_version_id = s.version_id
WHERE a.workspace_id = $1
AND a.type = 'note'
AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
AND ($3::boolean OR a.audience <> 'agent')
AND left(s.anchor, 1) <> '^'
AND ($4::text = '' OR strpos(lower(s.heading), lower($4::text)) > 0 OR strpos(lower(a.title), lower($4::text)) > 0)
ORDER BY a.updated_at DESC, s.position ASC
LIMIT 1000",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(include_agent)
        .bind(trimmed(&q, "q"))
        .fetch_all(&state.pool)
        .await
        .map_err(dbx)?;
    let headings: Vec<Value> = rows
        .into_iter()
        .map(
            |(page_id, title, path, audience, level, anchor, heading, position)| {
                json!({
                    "page_id": page_id.to_string(),
                    "page_title": title,
                    "page_path": path.unwrap_or_default(),
                    "audience": audience,
                    "level": level,
                    "anchor": anchor,
                    "heading": heading,
                    "position": position,
                })
            },
        )
        .collect();
    Ok(private_no_store(&json!({ "headings": headings })))
}

// ---------------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------------

/// Go `knowledgeJob`.
pub(crate) fn knowledge_job(job: &vesper_db::models::KnowledgeImport) -> Value {
    json!({
        "id": job.id,
        "state": job.state,
        "folder": job.folder,
        "policy": job.policy,
        "plan": job.plan,
        "report": job.report,
        "files_done": job.files_done,
        "error": job.error,
        "created_at": job.created_at,
        "updated_at": job.updated_at,
    })
}

/// Go `GET /api/v1/knowledge/imports`: `{"imports": [...]}`, newest first (50).
async fn list_knowledge_imports(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let jobs: Vec<vesper_db::models::KnowledgeImport> = sqlx::query_as(
        "SELECT * FROM knowledge_imports WHERE workspace_id=$1 AND user_id=$2 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let out: Vec<Value> = jobs.iter().map(knowledge_job).collect();
    Ok(no_store(&json!({ "imports": out })))
}

pub(crate) async fn get_import(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
) -> Result<Option<vesper_db::models::KnowledgeImport>, ApiError> {
    sqlx::query_as("SELECT * FROM knowledge_imports WHERE id=$1 AND workspace_id=$2 AND user_id=$3")
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(pool)
        .await
        .map_err(dbx)
}

/// Go `GET /api/v1/knowledge/imports/{id}`: one job; someone else's or missing is 404.
async fn get_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let job = get_import(&state.pool, id, user.workspace_id, user.id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(no_store(&knowledge_job(&job)))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ConfirmImportReq {
    policy: String,
}

/// Go `POST /api/v1/knowledge/imports/{id}/confirm`: queues the commit (202).
/// A job past `preview` (confirming twice) is 404, as in Go.
async fn confirm_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: ConfirmImportReq = decode_json(body).await?;
    if !matches!(req.policy.as_str(), "skip" | "replace" | "keep_both") {
        return Err(AppError::invalid("policy", "choose skip, replace or keep_both").into());
    }
    let job: Option<vesper_db::models::KnowledgeImport> = sqlx::query_as(
        "UPDATE knowledge_imports SET state='queued_commit',policy=$4,updated_at=now()
WHERE id=$1 AND workspace_id=$2 AND user_id=$3 AND state='preview' RETURNING *",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&req.policy)
    .fetch_optional(&state.pool)
    .await
    .map_err(dbx)?;
    let job = job.ok_or(AppError::NotFound)?;
    Ok(cached(
        StatusCode::ACCEPTED,
        &knowledge_job(&job),
        "no-store",
    ))
}

/// Go `POST /api/v1/knowledge/imports/{id}/cancel`: ends an unconfirmed job as
/// undone; a confirmed one is a 409, a missing one a 404.
async fn cancel_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let job: Option<vesper_db::models::KnowledgeImport> = sqlx::query_as(
        "UPDATE knowledge_imports SET state='undone',updated_at=now()
WHERE id=$1 AND workspace_id=$2 AND user_id=$3 AND state IN('queued','preview') RETURNING *",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(dbx)?;
    match job {
        Some(job) => Ok(no_store(&knowledge_job(&job))),
        None => {
            if get_import(&state.pool, id, user.workspace_id, user.id)
                .await?
                .is_some()
            {
                Err(AppError::conflict(
                    "only an import that hasn't been confirmed can be canceled; undo a finished one",
                )
                .into())
            } else {
                Err(AppError::NotFound.into())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Wiki (OpenAPI): canvas-pages, export, import, citations
// ---------------------------------------------------------------------------

/// Go `GetCanvasPage`: `{"id", "path", "title"}` of the page a deck or design is.
async fn get_wiki_canvas_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let canvas = parse_uuid(&canvas_id, "canvas_id")?;
    let row: Option<(Uuid, Option<String>, String)> = sqlx::query_as(
        "SELECT ar.id, ar.path, ar.title FROM artifacts ar
WHERE ar.canvas_id = $1 AND ar.workspace_id = $2 AND artifact_visible(ar.audience, ar.owner_user_id, $3::uuid)",
    )
    .bind(canvas)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(dbx)?;
    let (id, path, title) = row.ok_or(AppError::NotFound)?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": id, "path": path.unwrap_or_default(), "title": title }),
    ))
}

/// Go `ExportWiki`: every visible published page as a vault zip.
async fn export_wiki(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let buf = run_local(move || async move {
        let mut conn = state.pool.acquire().await.map_err(dbe)?;
        let mut buf: Vec<u8> = Vec::new();
        vesper_knowledge::wiki::export(&mut conn, ws, &mut buf).await?;
        Ok::<_, AppError>(buf)
    })
    .await?;
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"vesper-wiki.zip\""),
            ),
        ],
        buf,
    )
        .into_response())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The bytes of the multipart part named `file`, as Go's `ImportWiki` reads
/// them. `None` when the form has no such part.
fn multipart_file_field(headers: &HeaderMap, raw: &[u8]) -> Result<Option<Vec<u8>>, ApiError> {
    let malformed = || {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "body: malformed multipart form",
            "body",
        )
    };
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = ct
        .split(';')
        .map(str::trim)
        .find_map(|p| {
            let (k, v) = p.split_once('=')?;
            k.trim()
                .eq_ignore_ascii_case("boundary")
                .then(|| v.trim().trim_matches('"').to_owned())
        })
        .filter(|b| !b.is_empty())
        .ok_or_else(malformed)?;
    let delim = format!("--{boundary}").into_bytes();
    let mut pos = 0usize;
    while let Some(idx) = find_subslice(&raw[pos..], &delim) {
        pos += idx + delim.len();
        if raw[pos..].starts_with(b"--") {
            return Ok(None);
        }
        if raw[pos..].starts_with(b"\r\n") {
            pos += 2;
        }
        let Some(hdr_len) = find_subslice(&raw[pos..], b"\r\n\r\n") else {
            return Err(malformed());
        };
        let hdr = String::from_utf8_lossy(&raw[pos..pos + hdr_len]).to_ascii_lowercase();
        let data_start = pos + hdr_len + 4;
        let closing = [b"\r\n".as_slice(), &delim].concat();
        let Some(len) = find_subslice(&raw[data_start..], &closing) else {
            return Err(malformed());
        };
        if hdr.contains("name=\"file\"") {
            return Ok(Some(raw[data_start..data_start + len].to_vec()));
        }
        pos = data_start + len + 2;
    }
    Ok(None)
}

/// Go `ImportWiki`: a vault zip in the multipart `file` part; each `.md` file
/// creates or replaces its page. Returns `{created, updated, unchanged, skipped}`.
async fn import_wiki(
    State(state): State<AppState>,
    ext: Extensions,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (ws, uid) = (user.workspace_id, user.id);
    let raw = to_bytes(body, MAX_IMPORT_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    let data = multipart_file_field(&headers, &raw)?
        .ok_or_else(|| AppError::invalid("file", "is required"))?;
    let res =
        run_local(move || async move { wiki_service(&state).import(ws, uid, &data).await }).await?;
    Ok(json_response(StatusCode::OK, &res))
}

/// Go `GetWikiCitations`: runs and chats that read a page, from recorded reads.
async fn get_wiki_citations(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let visible: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM artifacts WHERE id = $1 AND workspace_id = $2
AND artifact_visible(audience, owner_user_id, $3::uuid)",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(dbx)?;
    visible.ok_or(AppError::NotFound)?;

    let rows = sqlx::query(
        "SELECT ru.id AS run_id, ru.purpose, a.id AS agent_id, a.name AS agent_name, a.handle AS agent_handle, a.color_index AS agent_color_index,
  coalesce(cs.id::text, '')::text AS chat_id, coalesce(cs.title, '')::text AS chat_title,
  count(*)::int AS reads, max(r.read_at)::timestamptz AS last_read_at
FROM artifact_reads r
JOIN artifact_versions v ON v.id = r.version_id
JOIN runs ru ON ru.id = r.run_id AND ru.workspace_id = $1
JOIN agents a ON a.id = r.agent_id
LEFT JOIN LATERAL (
  SELECT s.id, s.title FROM chat_sessions s
  WHERE ru.purpose IN ('chat', 'space_coordinator') AND s.workspace_id = ru.workspace_id AND s.created_by = $2::uuid
    AND (s.current_run_id = ru.id OR EXISTS (SELECT 1 FROM chat_messages m WHERE m.session_id = s.id AND m.run_id = ru.id))
  LIMIT 1
) cs ON true
WHERE v.artifact_id = $3
GROUP BY ru.id, a.id, cs.id, cs.title
ORDER BY max(r.read_at) DESC",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;
    let readers = sqlx::query(
        "SELECT a.id, a.name, a.handle, a.color_index, count(*)::int AS reads, max(r.read_at)::timestamptz AS last_read_at
FROM artifact_reads r
JOIN artifact_versions v ON v.id = r.version_id
JOIN agents a ON a.id = r.agent_id
WHERE v.artifact_id = $1 AND (r.run_id IS NULL OR NOT EXISTS (SELECT 1 FROM runs ru WHERE ru.id = r.run_id))
GROUP BY a.id ORDER BY max(r.read_at) DESC",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await
    .map_err(dbx)?;

    let is_chat_purpose = |p: &str| p == "chat" || p == "space_coordinator";
    let mut citations = Vec::with_capacity(rows.len());
    // Chats count by chat; another person's chat (not shown) by run.
    let mut chats = std::collections::HashSet::new();
    let mut runs = 0usize;
    for r in &rows {
        let run_id: Uuid = r.try_get("run_id").map_err(dbx)?;
        let purpose: String = r.try_get("purpose").map_err(dbx)?;
        let chat_id: String = r.try_get("chat_id").map_err(dbx)?;
        let chat_title: String = r.try_get("chat_title").map_err(dbx)?;
        let mut c = json!({
            "run_id": run_id,
            "purpose": purpose,
            "agent": {
                "id": r.try_get::<Uuid, _>("agent_id").map_err(dbx)?,
                "name": r.try_get::<String, _>("agent_name").map_err(dbx)?,
                "handle": r.try_get::<String, _>("agent_handle").map_err(dbx)?,
                "color_index": r.try_get::<i32, _>("agent_color_index").map_err(dbx)?,
            },
            "reads": r.try_get::<i32, _>("reads").map_err(dbx)?,
            "last_read_at": r.try_get::<DateTime<Utc>, _>("last_read_at").map_err(dbx)?,
        });
        if let Ok(cid) = Uuid::parse_str(&chat_id) {
            c["chat_id"] = json!(cid);
            c["chat_title"] = json!(chat_title);
            chats.insert(chat_id);
        } else if is_chat_purpose(&purpose) {
            chats.insert(format!("run:{run_id}"));
        }
        if !is_chat_purpose(&purpose) {
            runs += 1;
        }
        citations.push(c);
    }
    let unlinked: Vec<Value> = readers
        .iter()
        .map(|r| {
            Ok(json!({
                "agent": {
                    "id": r.try_get::<Uuid, _>("id")?,
                    "name": r.try_get::<String, _>("name")?,
                    "handle": r.try_get::<String, _>("handle")?,
                    "color_index": r.try_get::<i32, _>("color_index")?,
                },
                "reads": r.try_get::<i32, _>("reads")?,
                "last_read_at": r.try_get::<DateTime<Utc>, _>("last_read_at")?,
            }))
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(dbx)?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "runs": runs,
            "chats": chats.len(),
            "citations": citations,
            "unlinked": unlinked,
        }),
    ))
}
