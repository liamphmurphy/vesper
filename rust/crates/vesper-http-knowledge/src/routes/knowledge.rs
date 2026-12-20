//! Phase 3b Knowledge domain HTTP routes (`vesper-knowledge`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use chrono::{DateTime, FixedOffset, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
use vesper_knowledge::artifacts::{
    Actor as ArtifactActor, MetaPatch as ArtifactMetaPatch, NewArtifact, NewVersion,
    Service as ArtifactService,
};
use vesper_knowledge::canvas::Service as CanvasService;
use vesper_knowledge::designs::Service as DesignsService;
use vesper_knowledge::docs::Service as DocsService;
use vesper_knowledge::home::{PostCardInput, Service as HomeService};
use vesper_knowledge::memory::{
    Input as MemoryInput, Owner as MemoryOwner, Patch as MemoryPatch, Query as MemoryQuery,
    Scope as MemoryScope, Service as MemoryService, Source as MemorySource,
};
use vesper_knowledge::retention::service::{
    AnnotationFilter, CardFilter, CreateAnnotationInput, CreateCardInput, UpdateAnnotationInput,
    UpdateCardInput, UpsertProgressInput,
};
use vesper_knowledge::retention::{Rating, Service as RetentionService};
use vesper_knowledge::semantic::{RelatedQuery, Service as SemanticService};
use vesper_knowledge::sheets::Service as SheetsService;
use vesper_knowledge::slides::Service as SlidesService;
use vesper_knowledge::wiki::pages::PageQuery;
use vesper_knowledge::wiki::reviews::ReviewDecision;
use vesper_knowledge::wiki::{
    BaseInput, BasePropertyUpdate, Save as WikiSave, Service as WikiService,
};
use vesper_proto::error::ErrorCode;

mod subject;
use super::knowledge_wiki as kw;
use super::multipart_form::read_form;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // Artifacts
    ("GET", "/artifacts"),
    ("POST", "/artifacts"),
    ("GET", "/artifacts/{id}"),
    ("PATCH", "/artifacts/{id}"),
    ("POST", "/artifacts/{id}/versions"),
    ("GET", "/artifacts/{id}/versions/{versionId}/content"),
    ("POST", "/artifacts/{id}/versions/{versionId}/review"),
    (
        "GET",
        "/artifacts/{id}/versions/{versionId}/review-snapshot",
    ),
    // Canvases (GET /canvases is owned by library_spaces.rs)
    ("GET", "/canvases/{canvasId}"),
    ("GET", "/chats/{id}/canvases"),
    ("GET", "/chats/{id}/canvases/{canvasId}"),
    ("GET", "/chats/{id}/canvases/{canvasId}/comments"),
    ("POST", "/chats/{id}/canvases/{canvasId}/comments"),
    ("POST", "/chats/{id}/canvases/{canvasId}/comments/send"),
    (
        "PATCH",
        "/chats/{id}/canvases/{canvasId}/comments/{commentId}",
    ),
    (
        "DELETE",
        "/chats/{id}/canvases/{canvasId}/comments/{commentId}",
    ),
    (
        "POST",
        "/chats/{id}/canvases/{canvasId}/comments/{commentId}/apply",
    ),
    ("POST", "/chats/{id}/canvases/{canvasId}/promote"),
    ("POST", "/chats/{id}/canvases/{canvasId}/restore"),
    ("POST", "/chats/{id}/canvases/{canvasId}/versions"),
    // Designs
    ("GET", "/designs"),
    ("POST", "/designs"),
    ("GET", "/designs/{canvasId}"),
    ("PATCH", "/designs/{canvasId}"),
    ("DELETE", "/designs/{canvasId}"),
    ("POST", "/designs/{canvasId}/assets"),
    ("GET", "/designs/{canvasId}/assets/{assetId}"),
    ("POST", "/designs/{canvasId}/duplicate"),
    ("POST", "/designs/{canvasId}/library"),
    ("GET", "/designs/{canvasId}/proposals"),
    ("POST", "/designs/{canvasId}/proposals/{proposalId}/resolve"),
    ("GET", "/designs/{canvasId}/render"),
    ("PATCH", "/designs/{canvasId}/settings"),
    ("POST", "/designs/{canvasId}/versions"),
    ("GET", "/designs/{canvasId}/versions/{seq}"),
    // Docs
    ("POST", "/docs"),
    ("POST", "/docs/{canvasId}/library"),
    ("POST", "/docs/{canvasId}/reviewed"),
    ("POST", "/docs/{canvasId}/wiki"),
    // Highlights & Link Previews
    ("GET", "/highlights"),
    ("GET", "/chat-messages/{messageId}/subject-photo"),
    ("GET", "/chat-messages/{messageId}/link-previews"),
    ("GET", "/chats/{id}/turns/{turnId}/link-previews"),
    ("GET", "/link-previews/{id}/image"),
    ("POST", "/link-previews/source-image"),
    // Knowledge graph / links / search
    ("GET", "/knowledge/backlinks"),
    ("GET", "/knowledge/graph"),
    ("POST", "/knowledge/link-mention"),
    ("GET", "/knowledge/resolve"),
    ("GET", "/knowledge/search"),
    ("GET", "/knowledge/suggest"),
    ("GET", "/search"),
    // Memories & space memory proposals
    ("GET", "/memories"),
    ("POST", "/memories"),
    ("DELETE", "/memories"),
    ("GET", "/memories/export"),
    ("POST", "/memories/import"),
    ("GET", "/memories/{id}"),
    ("PATCH", "/memories/{id}"),
    ("DELETE", "/memories/{id}"),
    ("GET", "/chat-spaces/{spaceId}/memory-proposals"),
    (
        "POST",
        "/chat-spaces/{spaceId}/memory-proposals/{proposalId}/decide",
    ),
    // Slides & slide themes
    ("GET", "/slide-starters"),
    ("GET", "/slide-themes"),
    ("POST", "/slide-themes"),
    ("PATCH", "/slide-themes/{themeId}"),
    ("DELETE", "/slide-themes/{themeId}"),
    ("GET", "/slides"),
    ("POST", "/slides"),
    ("PATCH", "/slides/{canvasId}"),
    ("DELETE", "/slides/{canvasId}"),
    ("POST", "/slides/{canvasId}/assets"),
    ("GET", "/slides/{canvasId}/assets/{assetId}"),
    ("POST", "/slides/{canvasId}/duplicate"),
    ("POST", "/slides/{canvasId}/library"),
    // Wiki
    ("GET", "/wiki/adrs"),
    ("GET", "/wiki/canvas-pages/{canvas_id}"),
    ("GET", "/wiki/export"),
    ("POST", "/wiki/import"),
    ("GET", "/wiki/page"),
    ("GET", "/wiki/pages"),
    ("POST", "/wiki/pages"),
    ("PUT", "/wiki/pages/{id}"),
    ("GET", "/wiki/pages/{id}/citations"),
    ("GET", "/wiki/patterns"),
    ("GET", "/wiki/suggestions"),
    ("POST", "/wiki/suggestions/{versionId}/{decision}"),
];

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 4 << 20;
const MAX_UPLOAD_BODY: usize = 32 << 20;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        // Artifacts (OpenAPI)
        .route(
            "/api/v1/artifacts",
            get(list_artifacts).post(create_artifact),
        )
        .route(
            "/api/v1/artifacts/{id}",
            get(get_artifact).patch(patch_artifact),
        )
        .route(
            "/api/v1/artifacts/{id}/versions",
            post(create_artifact_version),
        )
        .route(
            "/api/v1/artifacts/{id}/versions/{versionId}/content",
            get(get_artifact_version_content),
        )
        .route(
            "/api/v1/artifacts/{id}/versions/{versionId}/review",
            post(review_artifact_version),
        )
        .route(
            "/api/v1/artifacts/{id}/versions/{versionId}/review-snapshot",
            get(get_artifact_version_review_snapshot),
        )
        // Canvases (OpenAPI; GET /api/v1/canvases is in library_spaces.rs)
        .route("/api/v1/canvases/{canvasId}", get(get_my_canvas))
        .route("/api/v1/chats/{id}/canvases", get(list_chat_canvases))
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}",
            get(get_chat_canvas),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/comments",
            get(list_canvas_comments).post(create_canvas_comment),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/comments/{commentId}",
            patch(update_canvas_comment).delete(delete_canvas_comment),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/comments/{commentId}/apply",
            post(apply_canvas_comment),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/promote",
            post(promote_chat_canvas),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/restore",
            post(restore_chat_canvas),
        )
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/versions",
            post(create_chat_canvas_version),
        )
        // Designs (OpenAPI)
        .route("/api/v1/designs", get(list_designs).post(create_design))
        .route(
            "/api/v1/designs/{canvasId}",
            get(get_design).patch(patch_design).delete(delete_design),
        )
        .route(
            "/api/v1/designs/{canvasId}/assets",
            post(upload_design_asset),
        )
        .route(
            "/api/v1/designs/{canvasId}/assets/{assetId}",
            get(get_design_asset),
        )
        .route(
            "/api/v1/designs/{canvasId}/proposals",
            get(list_design_proposals),
        )
        .route(
            "/api/v1/designs/{canvasId}/settings",
            patch(patch_design_settings),
        )
        .route(
            "/api/v1/designs/{canvasId}/versions/{seq}",
            get(get_design_version),
        )
        // Docs (OpenAPI)
        .route("/api/v1/docs", post(create_doc))
        // Highlights & Link Previews (OpenAPI)
        .route("/api/v1/highlights", get(list_highlights))
        .route(
            "/api/v1/chat-messages/{messageId}/subject-photo",
            get(subject::photo),
        )
        .route(
            "/api/v1/chat-messages/{messageId}/link-previews",
            get(list_message_link_previews),
        )
        .route(
            "/api/v1/chats/{id}/turns/{turnId}/link-previews",
            get(list_live_link_previews),
        )
        .route(
            "/api/v1/link-previews/{id}/image",
            get(get_link_preview_image),
        )
        .route(
            "/api/v1/link-previews/source-image",
            post(preview_source_image),
        )
        // Knowledge graph, search, links (OpenAPI)
        .route("/api/v1/knowledge/backlinks", get(get_knowledge_backlinks))
        .route("/api/v1/knowledge/graph", get(get_knowledge_graph))
        .route(
            "/api/v1/knowledge/link-mention",
            post(link_knowledge_mention),
        )
        .route("/api/v1/knowledge/resolve", get(resolve_knowledge_ref))
        .route("/api/v1/knowledge/search", get(search_knowledge))
        .route("/api/v1/knowledge/suggest", get(suggest_knowledge))
        .route("/api/v1/search", get(super::palette_search::search))
        // Knowledge pages, folders, reviews, capture, templates, network
        .route(
            "/api/v1/knowledge/pages",
            get(list_knowledge_pages).post(create_knowledge_page),
        )
        .route("/api/v1/knowledge/query", post(query_knowledge_pages))
        .route(
            "/api/v1/knowledge/pages/{id}",
            get(get_knowledge_page)
                .put(update_knowledge_page)
                .delete(delete_knowledge_page),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/reviews/{version}/resolve",
            post(resolve_knowledge_page_review),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/restore/{version}",
            post(restore_knowledge_page_version),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/query",
            get(get_knowledge_page_query),
        )
        .route("/api/v1/knowledge/daily", post(create_daily_page))
        .route("/api/v1/knowledge/capture", post(capture_knowledge_note))
        .route(
            "/api/v1/knowledge/pages/{id}/file",
            post(file_knowledge_capture),
        )
        .route(
            "/api/v1/knowledge/pages/from-canvas",
            post(create_page_from_canvas),
        )
        // Knowledge assets, attachments, headings
        .route("/api/v1/knowledge/assets", post(upload_knowledge_asset))
        .route("/api/v1/knowledge/assets/{id}", get(get_knowledge_asset))
        .route(
            "/api/v1/knowledge/attachments/{id}",
            patch(rename_knowledge_attachment).delete(delete_knowledge_attachment),
        )
        // Knowledge bases
        .route(
            "/api/v1/knowledge/bases",
            get(list_knowledge_bases).post(create_knowledge_base),
        )
        .route("/api/v1/knowledge/bases/query", post(query_knowledge_base))
        .route(
            "/api/v1/knowledge/bases/cells",
            patch(patch_knowledge_base_cells),
        )
        .route(
            "/api/v1/knowledge/bases/{id}",
            get(get_knowledge_base)
                .put(update_knowledge_base)
                .delete(delete_knowledge_base),
        )
        .route(
            "/api/v1/knowledge/bases/{id}/rows",
            get(list_knowledge_base_rows),
        )
        // Knowledge imports
        .route("/api/v1/knowledge/imports", post(create_knowledge_import))
        .route(
            "/api/v1/knowledge/imports/{id}/undo",
            post(undo_knowledge_import),
        )
        // Wiki (OpenAPI)
        .route("/api/v1/wiki/adrs", get(list_wiki_adrs))
        .route("/api/v1/wiki/page", get(get_wiki_page_by_path))
        .route(
            "/api/v1/wiki/pages",
            get(list_wiki_pages).post(create_wiki_page),
        )
        .route("/api/v1/wiki/pages/{id}", put(update_wiki_page))
        .route("/api/v1/wiki/patterns", get(list_wiki_patterns))
        .route("/api/v1/wiki/suggestions", get(list_wiki_suggestions))
        .route(
            "/api/v1/wiki/suggestions/{versionId}/{decision}",
            post(decide_wiki_suggestion),
        )
        // Slides & slide themes (OpenAPI)
        .route("/api/v1/slides", get(list_slides).post(create_slides))
        .route(
            "/api/v1/slides/{canvasId}",
            patch(patch_slides).delete(delete_slides),
        )
        .route("/api/v1/slides/{canvasId}/assets", post(upload_slide_asset))
        .route(
            "/api/v1/slides/{canvasId}/assets/{assetId}",
            get(get_slide_asset),
        )
        // Sheets
        .route("/api/v1/sheets", get(list_sheets).post(create_sheet))
        .route(
            "/api/v1/sheets/{id}",
            get(get_sheet).patch(patch_sheet).delete(delete_sheet),
        )
        .route("/api/v1/sheets/{id}/mutate", post(mutate_sheet))
        .route("/api/v1/sheets/{id}/import-csv", post(import_sheet_csv))
        .route("/api/v1/sheets/{id}/export-csv", get(export_sheet_csv))
        .route("/api/v1/sheets/{id}/proposals", get(list_sheet_proposals))
        .route(
            "/api/v1/sheets/{id}/proposals/{pid}/apply",
            post(apply_sheet_proposal),
        )
        .route(
            "/api/v1/sheets/{id}/proposals/{pid}/reject",
            post(reject_sheet_proposal),
        )
        .route("/api/v1/sheets/{id}/evaluate", post(evaluate_sheet_formula))
        // Memories (OpenAPI) + Memory insights
        .route(
            "/api/v1/memories",
            get(list_memories)
                .post(create_memory)
                .delete(delete_all_memories),
        )
        .route("/api/v1/memories/export", get(export_memories))
        .route("/api/v1/memories/import", post(import_memories))
        .route("/api/v1/memories/insights/run", post(run_memory_insights))
        .route(
            "/api/v1/memories/{id}",
            get(get_memory).patch(patch_memory).delete(delete_memory),
        )
        // Semantic search
        .route("/api/v1/search/related", get(search_related))
        .route("/api/v1/search/workspace", get(search_workspace))
        .route("/api/v1/search/reindex", post(reindex_search))
        .route("/api/v1/search/status", get(get_search_status))
        .route("/api/v1/search/power-state", post(set_search_power_state))
        // Home feed
        .route("/api/v1/home/summary", get(get_home_summary))
        .route(
            "/api/v1/home/cards",
            get(list_home_cards).post(post_home_card),
        )
        .route("/api/v1/home/cards/{id}/dismiss", post(dismiss_home_card))
        // Reader & Retention
        .route(
            "/api/v1/reader/annotations",
            get(list_reader_annotations).post(create_reader_annotation),
        )
        .route(
            "/api/v1/reader/annotations/{id}",
            patch(update_reader_annotation).delete(delete_reader_annotation),
        )
        .route(
            "/api/v1/reader/progress",
            get(get_reader_progress).put(put_reader_progress),
        )
        .route("/api/v1/reader/article", get(get_reader_article))
        .route("/api/v1/reader/transcript", get(get_reader_transcript))
        .route(
            "/api/v1/retention/cards",
            get(list_retention_cards).post(create_retention_cards),
        )
        .route(
            "/api/v1/retention/cards/{id}",
            patch(update_retention_card).delete(delete_retention_card),
        )
        .route("/api/v1/retention/queue", get(get_retention_queue))
        .route(
            "/api/v1/retention/cards/{first}/{second}",
            post(retention_card_action),
        )
}

// ---------------------------------------------------------------------------
// Service constructors & shared helpers
// ---------------------------------------------------------------------------

fn artifact_service(state: &AppState) -> Arc<ArtifactService> {
    if state.artifact_bucket.as_ref() != state.services.artifacts.bucket {
        return Arc::new(ArtifactService {
            pool: state.pool.clone(),
            blobs: Some(Arc::clone(&state.blobs)),
            bucket: state.artifact_bucket.to_string(),
        });
    }
    Arc::clone(&state.services.artifacts)
}

pub(crate) fn wiki_service(state: &AppState) -> Arc<WikiService> {
    if state.artifact_bucket.as_ref() != state.services.artifacts.bucket {
        return Arc::new(WikiService::new(
            state.pool.clone(),
            (*artifact_service(state)).clone(),
        ));
    }
    Arc::clone(&state.services.wiki)
}

fn canvas_service(state: &AppState) -> Arc<CanvasService> {
    Arc::clone(&state.services.canvas)
}

fn docs_service(state: &AppState) -> DocsService {
    crate::chat_ports::docs_service(state)
}

fn designs_service(state: &AppState) -> DesignsService {
    crate::chat_ports::designs_service(state)
}

fn slides_service(state: &AppState) -> SlidesService {
    crate::chat_ports::slides_service(state)
}

pub(crate) fn sheets_service(state: &AppState) -> Arc<SheetsService> {
    Arc::clone(&state.services.sheets)
}

fn memory_service(state: &AppState) -> Arc<MemoryService> {
    Arc::clone(&state.services.memory)
}

fn semantic_service(state: &AppState) -> Arc<SemanticService> {
    state
        .semantic
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.services.semantic))
}

#[allow(dead_code)]
pub(crate) fn folder_sync_service(
    state: &AppState,
) -> Arc<vesper_knowledge::wiki::FolderSyncService> {
    state
        .folder_sync
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.services.folder_sync))
}

pub(crate) fn home_service(state: &AppState) -> Arc<HomeService> {
    Arc::clone(&state.services.home)
}

fn retention_service(state: &AppState) -> Arc<RetentionService> {
    Arc::clone(&state.services.retention)
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid {field}"),
            field,
        )
    })
}

async fn decode_json<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON body: {e}"),
        )
    })
}

fn map_err(what: &str, err: impl std::fmt::Display) -> ApiError {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("not found") || lower.contains("no rows") {
        ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, msg)
    } else if lower.contains("conflict") || lower.contains("already exists") {
        ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, msg)
    } else if lower.contains("invalid") || lower.contains("required") || lower.contains("must ") {
        ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg)
    } else {
        ApiError::internal(what, err)
    }
}

fn parse_csv_param(raw: Option<&String>) -> Vec<String> {
    raw.map(|s| {
        s.split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 1. Artifacts
// ---------------------------------------------------------------------------

/// Names for the people and agents that authored things.
struct ActorDirectory {
    users: HashMap<Uuid, (String, String, Option<String>)>,
    agents: HashMap<Uuid, (String, i32)>,
}

impl ActorDirectory {
    async fn load(state: &AppState, ws: Uuid) -> Result<Self, ApiError> {
        let users = sqlx::query_as::<_, (Uuid, String, String, Option<String>)>(
            "SELECT id, name, initials, avatar_color FROM users WHERE workspace_id = $1",
        )
        .bind(ws)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list users", e))?;
        let agents = sqlx::query_as::<_, (Uuid, String, i32)>(
            "SELECT id, name, color_index FROM agents WHERE workspace_id = $1",
        )
        .bind(ws)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list agents", e))?;
        Ok(Self {
            users: users
                .into_iter()
                .map(|(id, n, i, c)| (id, (n, i, c)))
                .collect(),
            agents: agents.into_iter().map(|(id, n, c)| (id, (n, c))).collect(),
        })
    }

    fn actor(&self, typ: &str, id: Option<Uuid>) -> Value {
        let mut a = json!({ "type": typ, "name": "System" });
        let Some(id) = id else { return a };
        a["id"] = json!(id);
        match typ {
            "user" => match self.users.get(&id) {
                Some((name, initials, color)) => {
                    a["name"] = json!(name);
                    a["initials"] = json!(initials);
                    if let Some(c) = color {
                        a["avatar_color"] = json!(c);
                    }
                }
                None => a["name"] = json!("Deleted user"),
            },
            "agent" => match self.agents.get(&id) {
                Some((name, color_index)) => {
                    a["name"] = json!(name);
                    a["color_index"] = json!(color_index);
                }
                None => a["name"] = json!("Deleted agent"),
            },
            _ => {}
        }
        a
    }
}

fn artifact_content_json(
    is_markdown: bool,
    content_type: &str,
    size_bytes: i64,
    filename: Option<&str>,
    sections: i32,
) -> Value {
    let kind = match (is_markdown, content_type) {
        (true, vesper_knowledge::artifacts::MOCKUP_CONTENT_TYPE) => "svg",
        (true, _) => "markdown",
        _ => "file",
    };
    let mut c = json!({
        "kind": kind,
        "content_type": content_type,
        "size_bytes": size_bytes,
        "sections": sections,
    });
    if let Some(f) = filename {
        c["filename"] = json!(f);
    }
    c
}

async fn list_artifacts(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let viewer = vesper_core::pageview::from();
    let kind = q.get("type").cloned().filter(|t| !t.is_empty());
    let search = q
        .get("q")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    // The search box: the index finds the matching artifacts (partial words
    // and typos too); the SQL below still decides who may see them.
    let found: Option<Vec<Uuid>> = match &search {
        None => None,
        Some(text) => {
            let mut req = vesper_search::SearchRequest::new(ws, text.as_str())
                .kinds([vesper_search::Kind::Artifact])
                .limit(2000)
                .snippets(false)
                .typing();
            if let Some(u) = viewer.user_id {
                req = req.viewer(u);
            }
            if !viewer.include_agent {
                req = req.exclude_tags(["audience:agent".to_owned()]);
            }
            let res = vesper_search::search(&state.pool, req)
                .await
                .map_err(|e| ApiError::internal("search artifacts", e))?;
            Some(res.hits.into_iter().map(|h| h.id).collect())
        }
    };
    let rows = sqlx::query(
        "SELECT ar.id, ar.type, ar.title, ar.number, ar.summary, ar.author_type, ar.author_id, \
           ar.updated_at, ar.created_at, ar.path, \
           v.label AS version_label, v.seq AS version_seq, v.content_type, v.size_bytes, \
           v.filename, v.review_state, \
           (v.body_md IS NOT NULL)::bool AS is_markdown, \
           (SELECT count(*) FROM artifact_sections s WHERE s.version_id = v.id)::int AS section_count \
         FROM artifacts ar \
         JOIN artifact_versions v ON v.id = ar.current_version_id \
         WHERE artifact_visible(ar.audience, ar.owner_user_id, $1::uuid) \
           AND ($2::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $3 \
           AND (CASE WHEN $4::text IS NULL THEN ar.type <> 'note' ELSE ar.type = $4 END) \
           AND ($5::uuid[] IS NULL OR ar.id = ANY($5::uuid[])) \
         ORDER BY ar.updated_at DESC \
         LIMIT 500",
    )
    .bind(viewer.user_id)
    .bind(viewer.include_agent)
    .bind(ws)
    .bind(&kind)
    .bind(found.as_deref())
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list artifacts", e))?;
    let by_type = sqlx::query_as::<_, (String, i32)>(
        "SELECT type, count(*)::int AS n FROM artifacts \
         WHERE artifact_visible(audience, owner_user_id, $1::uuid) \
           AND ($2::boolean OR audience <> 'agent') AND workspace_id = $3 \
           AND current_version_id IS NOT NULL \
           AND ($4::uuid[] IS NULL OR id = ANY($4::uuid[])) \
         GROUP BY type",
    )
    .bind(viewer.user_id)
    .bind(viewer.include_agent)
    .bind(ws)
    .bind(found.as_deref())
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("count artifacts", e))?;
    let dir = ActorDirectory::load(&state, ws).await?;

    let mut counts = json!({
        "all": 0, "note": 0, "prd": 0, "spec": 0, "adr": 0,
        "report": 0, "design": 0, "mockup": 0,
    });
    for (typ, n) in by_type {
        if typ != "note" {
            counts["all"] = json!(counts["all"].as_i64().unwrap_or(0) + i64::from(n));
        }
        if counts.get(&typ).is_some() && typ != "all" {
            counts[typ.as_str()] = json!(n);
        }
    }
    let artifacts: Vec<Value> = rows
        .iter()
        .map(|r| {
            let typ: String = r.get("type");
            let number: Option<i32> = r.get("number");
            let author_id: Uuid = r.get("author_id");
            let mut a = json!({
                "id": r.get::<Uuid, _>("id"),
                "type": typ,
                "title": r.get::<String, _>("title"),
                "summary": r.get::<String, _>("summary"),
                "author": dir.actor(&r.get::<String, _>("author_type"), Some(author_id)),
                "version_label": r.get::<String, _>("version_label"),
                "content": artifact_content_json(
                    r.get("is_markdown"),
                    &r.get::<String, _>("content_type"),
                    r.get("size_bytes"),
                    r.get::<Option<String>, _>("filename").as_deref(),
                    r.get("section_count"),
                ),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
            });
            if let Some(d) = vesper_knowledge::artifacts::service::display_id(&typ, number) {
                a["display_id"] = json!(d);
            }
            if let Some(p) = r.get::<Option<String>, _>("path") {
                a["path"] = json!(p);
            }
            if let Some(s) = r.get::<Option<String>, _>("review_state") {
                a["review_state"] = json!(s);
            }
            a
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "artifacts": artifacts, "counts": counts }),
    ))
}

/// One artifact the viewer may see.
async fn visible_artifact(
    state: &AppState,
    ws: Uuid,
    id: Uuid,
) -> Result<vesper_db::models::Artifact, ApiError> {
    let viewer = vesper_core::pageview::from();
    sqlx::query_as::<_, vesper_db::models::Artifact>(
        "SELECT * FROM artifacts \
         WHERE artifact_visible(audience, owner_user_id, $1::uuid) AND id = $2 AND workspace_id = $3",
    )
    .bind(viewer.user_id)
    .bind(id)
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get artifact", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "artifact not found",
        )
    })
}

/// One version of an artifact the viewer may see.
async fn visible_version(
    state: &AppState,
    ws: Uuid,
    artifact: Uuid,
    version: Uuid,
) -> Result<vesper_db::models::ArtifactVersion, ApiError> {
    let viewer = vesper_core::pageview::from();
    sqlx::query_as::<_, vesper_db::models::ArtifactVersion>(
        "SELECT v.* FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id \
         WHERE artifact_visible(a.audience, a.owner_user_id, $1::uuid) \
           AND v.id = $2 AND v.artifact_id = $3 AND a.workspace_id = $4",
    )
    .bind(viewer.user_id)
    .bind(version)
    .bind(artifact)
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get artifact version", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "version not found",
        )
    })
}

async fn artifact_detail(
    state: &AppState,
    ws: Uuid,
    a: &vesper_db::models::Artifact,
) -> Result<Value, ApiError> {
    let db = |what: &'static str| move |e: sqlx::Error| ApiError::internal(what, e);
    let viewer = vesper_core::pageview::from().user_id;
    let dir = ActorDirectory::load(state, ws).await?;
    let mut out = json!({
        "audience": a.audience,
        "id": a.id,
        "type": a.r#type,
        "title": a.title,
        "summary": a.summary,
        "author": dir.actor(&a.author_type, Some(a.author_id)),
        "created_at": a.created_at,
        "updated_at": a.updated_at,
        "outline": [],
        "read_by": [],
        "versions": [],
        "suggestions": 0,
    });
    if let Some(d) = vesper_knowledge::artifacts::service::display_id(&a.r#type, a.number) {
        out["display_id"] = json!(d);
    }
    if let Some(p) = &a.path {
        out["path"] = json!(p);
    }
    if let Some(w) = a.sheet_workbook_id {
        out["kind"] = json!("sheet");
        out["sheet_workbook_id"] = json!(w);
    } else if let Some(c) = a.canvas_id {
        let ck: String = sqlx::query_scalar("SELECT kind FROM chat_canvases WHERE id = $1")
            .bind(c)
            .fetch_one(&state.pool)
            .await
            .map_err(db("canvas kind"))?;
        out["kind"] = json!(match ck.as_str() {
            "deck" => "deck",
            "design" => "design",
            _ => "document",
        });
        out["canvas_id"] = json!(c);
    } else if a.r#type == "note" {
        out["kind"] = json!("document");
    }
    // A page that so far exists only as an agent's suggestion.
    let Some(current) = a.current_version_id else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "artifact not found",
        ));
    };
    if a.r#type == "note" {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id \
             WHERE artifact_visible(ar.audience, ar.owner_user_id, $1::uuid) \
               AND ar.workspace_id = $2 AND v.state = 'suggested' AND v.artifact_id = $3",
        )
        .bind(viewer)
        .bind(ws)
        .bind(a.id)
        .fetch_one(&state.pool)
        .await
        .map_err(db("list suggestions"))?;
        out["suggestions"] = json!(n);
    }
    let cur = visible_version(state, ws, a.id, current).await?;
    let sections = sqlx::query(
        "SELECT s.id, s.position, s.level, s.anchor, s.heading, \
           (SELECT count(*) FROM artifact_reads r \
              JOIN artifact_sections s2 ON s2.id = r.section_id \
              JOIN artifact_versions v2 ON v2.id = s2.version_id \
            WHERE v2.artifact_id = $1 AND s2.anchor = s.anchor)::int AS citations \
         FROM artifact_sections s \
         WHERE EXISTS (SELECT 1 FROM artifact_versions v JOIN artifacts ar ON ar.id = v.artifact_id \
                       WHERE v.id = s.version_id \
                         AND artifact_visible(ar.audience, ar.owner_user_id, $3::uuid)) \
           AND s.version_id = $2 \
         ORDER BY s.position",
    )
    .bind(a.id)
    .bind(cur.id)
    .bind(viewer)
    .fetch_all(&state.pool)
    .await
    .map_err(db("list sections"))?;
    out["outline"] = json!(
        sections
            .iter()
            .map(|s| json!({
                "id": s.get::<Uuid, _>("id"),
                "level": s.get::<i32, _>("level"),
                "anchor": s.get::<String, _>("anchor"),
                "heading": s.get::<String, _>("heading"),
                "citations": s.get::<i32, _>("citations"),
            }))
            .collect::<Vec<_>>()
    );
    if a.r#type == "note" {
        let props = vesper_knowledge::artifacts::properties::decode_properties(&cur.properties);
        let aliases = vesper_knowledge::artifacts::properties::string_list(props.get("aliases"))
            .unwrap_or_default();
        let tags: Vec<String> = sqlx::query_scalar(
            "SELECT pt.tag FROM page_tags pt JOIN artifacts ar ON ar.id = pt.artifact_id \
             WHERE pt.artifact_id = $1 AND artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) \
             ORDER BY pt.tag",
        )
        .bind(a.id)
        .bind(viewer)
        .fetch_all(&state.pool)
        .await
        .map_err(db("page tags"))?;
        out["properties"] = Value::Object(props);
        out["aliases"] = json!(aliases);
        out["tags"] = json!(tags);
    }
    out["body_md"] = json!(cur.body_md);

    let versions = sqlx::query(
        "SELECT id, seq, label, filename, content_type, size_bytes, note, created_by_type, \
           created_by_id, created_at, review_state, reviewed_by_user_id, reviewed_at, review_note, \
           review_pins, review_snapshot_key, review_snapshot_renderer, review_snapshot_sha256 \
         FROM artifact_versions \
         WHERE artifact_id = $1 \
           AND EXISTS (SELECT 1 FROM artifacts ar WHERE ar.id = artifact_id \
                       AND artifact_visible(ar.audience, ar.owner_user_id, $2::uuid)) \
           AND state = 'published' AND label <> 'suggestion' \
         ORDER BY seq DESC",
    )
    .bind(a.id)
    .bind(viewer)
    .fetch_all(&state.pool)
    .await
    .map_err(db("list artifact versions"))?;
    let mut list = Vec::with_capacity(versions.len());
    let mut current_version = Value::Null;
    for v in &versions {
        let id: Uuid = v.get("id");
        let ct: String = v.get("content_type");
        let filename: Option<String> = v.get("filename");
        let is_md = (ct == "text/markdown"
            || ct == vesper_knowledge::artifacts::MOCKUP_CONTENT_TYPE)
            && filename.is_none();
        let n_sections = if id == cur.id {
            sections.len() as i32
        } else {
            0
        };
        let created_by_id: Uuid = v.get("created_by_id");
        let mut av = json!({
            "id": id,
            "seq": v.get::<i32, _>("seq"),
            "label": v.get::<String, _>("label"),
            "note": v.get::<String, _>("note"),
            "created_at": v.get::<DateTime<Utc>, _>("created_at"),
            "created_by": dir.actor(&v.get::<String, _>("created_by_type"), Some(created_by_id)),
            "content": artifact_content_json(
                is_md,
                &ct,
                v.get("size_bytes"),
                filename.as_deref(),
                n_sections,
            ),
        });
        if let Some(state_) = v.get::<Option<String>, _>("review_state") {
            let pins: Value = v.get("review_pins");
            let mut review = json!({
                "state": state_,
                "note": v.get::<String, _>("review_note"),
                "pins": if pins.is_array() { pins } else { json!([]) },
            });
            if let Some(at) = v.get::<Option<DateTime<Utc>>, _>("reviewed_at") {
                review["reviewed_at"] = json!(at);
            }
            if v.get::<Option<String>, _>("review_snapshot_key").is_some() {
                review["snapshot"] = json!({
                    "renderer": v.get::<Option<String>, _>("review_snapshot_renderer").unwrap_or_default(),
                    "source_sha256": v.get::<Option<String>, _>("review_snapshot_sha256").unwrap_or_default(),
                });
            }
            if let Some(uid) = v.get::<Option<Uuid>, _>("reviewed_by_user_id")
                && let Some(u) = sqlx::query_as::<
                    _,
                    (
                        Uuid,
                        String,
                        String,
                        Option<String>,
                        Option<String>,
                        DateTime<Utc>,
                    ),
                >(
                    "SELECT id, name, initials, avatar_color, avatar_key, updated_at \
                     FROM users WHERE id = $1 AND workspace_id = $2",
                )
                .bind(uid)
                .bind(ws)
                .fetch_optional(&state.pool)
                .await
                .map_err(db("get user"))?
            {
                let mut by = json!({ "id": u.0, "name": u.1, "initials": u.2 });
                if let Some(c) = u.3 {
                    by["avatar_color"] = json!(c);
                }
                if u.4.is_some() {
                    by["avatar_url"] = json!(format!(
                        "/api/v1/users/{}/avatar?v={}",
                        u.0,
                        u.5.timestamp()
                    ));
                }
                review["reviewed_by"] = by;
            }
            av["review"] = review;
        }
        if id == cur.id {
            current_version = av.clone();
        }
        list.push(av);
    }
    out["versions"] = json!(list);
    out["current_version"] = current_version;

    let readers = sqlx::query(
        "SELECT ag.id, ag.name, ag.handle, ag.color_index, count(*)::int AS reads, \
           max(r.read_at)::timestamptz AS last_read_at \
         FROM artifact_reads r \
         JOIN artifact_versions v ON v.id = r.version_id \
         JOIN agents ag ON ag.id = r.agent_id \
         WHERE v.artifact_id = $1 \
         GROUP BY ag.id ORDER BY max(r.read_at) DESC",
    )
    .bind(a.id)
    .fetch_all(&state.pool)
    .await
    .map_err(db("list artifact readers"))?;
    out["read_by"] = json!(
        readers
            .iter()
            .map(|r| json!({
                "agent": {
                    "id": r.get::<Uuid, _>("id"),
                    "name": r.get::<String, _>("name"),
                    "handle": r.get::<String, _>("handle"),
                    "color_index": r.get::<i32, _>("color_index"),
                },
                "reads": r.get::<i32, _>("reads"),
                "last_read_at": r.get::<DateTime<Utc>, _>("last_read_at"),
            }))
            .collect::<Vec<_>>()
    );
    Ok(out)
}

fn artifact_json(a: &vesper_db::models::Artifact) -> Value {
    json!({
        "id": a.id,
        "workspace_id": a.workspace_id,
        "type": a.r#type,
        "title": a.title,
        "number": a.number,
        "summary": a.summary,
        "author_type": a.author_type,
        "author_id": a.author_id,
        "current_version_id": a.current_version_id,
        "path": a.path,
        "audience": a.audience,
        "owner_user_id": a.owner_user_id,
        "persona_direct": a.persona_direct,
        "persona_paused": a.persona_paused,
        "chat_session_id": a.chat_session_id,
        "canvas_id": a.canvas_id,
        "sheet_workbook_id": a.sheet_workbook_id,
        "created_at": a.created_at,
        "updated_at": a.updated_at,
    })
}

fn canvas_version_json(v: &vesper_db::models::ChatCanvasVersion) -> Value {
    json!({
        "id": v.id,
        "canvas_id": v.canvas_id,
        "seq": v.seq,
        "body": v.body,
        "note": v.note,
        "author_type": v.author_type,
        "author_id": v.author_id,
        "created_at": v.created_at,
    })
}

fn memory_json(m: &vesper_db::models::Memory) -> Value {
    json!({
        "id": m.id,
        "workspace_id": m.workspace_id,
        "user_id": m.user_id,
        "title": m.title,
        "summary": m.summary,
        "body": m.body,
        "tags": m.tags,
        "type": m.r#type,
        "source": m.source,
        "source_chat_id": m.source_chat_id,
        "source_run_id": m.source_run_id,
        "superseded_by": m.superseded_by,
        "retired_reason": m.retired_reason,
        "created_at": m.created_at,
        "updated_at": m.updated_at,
    })
}

fn memory_save_result_json(r: &vesper_knowledge::memory::SaveResult) -> Value {
    json!({
        "memory": memory_json(&r.memory),
        "updated": r.updated,
        "previous": r.previous.as_ref().map(memory_json),
    })
}

fn adr_json(a: &vesper_knowledge::wiki::adrs::Adr) -> Value {
    json!({
        "id": a.id,
        "title": a.title,
        "path": a.path,
        "display_id": a.display_id,
        "href": a.href,
        "updated_at": a.updated_at,
    })
}

fn save_result_json(r: &vesper_knowledge::wiki::SaveResult) -> Value {
    json!({
        "note": artifact_json(&r.note),
        "version_id": r.version.as_ref().map(|v| v.id),
        "created": r.created,
        "state": r.state,
    })
}

/// A `multipart/form-data` form with `type`, `title`,
/// `summary`, `version_label` and either a `body_md` field or a `file` part.
async fn create_artifact(
    State(state): State<AppState>,
    ext: Extensions,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let form = read_form(&headers, body).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let svc = artifact_service(&state);
    let actor = ArtifactActor {
        kind: "user".to_owned(),
        id: uid,
    };
    let input = NewArtifact {
        r#type: form.str("type"),
        title: form.str("title"),
        summary: form.str("summary"),
        version_label: form.str("version_label"),
        content: form.content(),
        ..Default::default()
    };
    let created = svc
        .create(ws, &actor, input)
        .await
        .map_err(ApiError::from)?;
    // Re-read the row: the service's copy predates the new version.
    let a = visible_artifact(&state, ws, created.id).await?;
    let d = artifact_detail(&state, ws, &a).await?;
    Ok(json_response(StatusCode::CREATED, &d))
}

async fn get_artifact(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let a = visible_artifact(&state, user.workspace_id, artifact_id).await?;
    let d = artifact_detail(&state, user.workspace_id, &a).await?;
    Ok(json_response(StatusCode::OK, &d))
}

#[allow(dead_code)]
#[derive(Deserialize)]
struct PatchArtifactReq {
    title: Option<String>,
    state: Option<String>,
    metadata: Option<Value>,
}

async fn patch_artifact(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let req: PatchArtifactReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = artifact_service(&state);
    let patch = ArtifactMetaPatch {
        title: req.title,
        ..Default::default()
    };
    let updated = svc
        .update_meta(user.workspace_id, artifact_id, patch)
        .await
        .map_err(|e| map_err("patch artifact", e))?;
    let d = artifact_detail(&state, user.workspace_id, &updated).await?;
    Ok(json_response(StatusCode::OK, &d))
}

/// A `multipart/form-data` form with
/// `version_label`, `note` and either a `body_md` field or a `file` part.
async fn create_artifact_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let form = read_form(&headers, body).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let svc = artifact_service(&state);
    let actor = ArtifactActor {
        kind: "user".to_owned(),
        id: uid,
    };
    let input = NewVersion {
        label: form.str("version_label"),
        note: form.str("note"),
        content: form.content(),
        ..Default::default()
    };
    let ver = svc
        .add_version(ws, &actor, artifact_id, input)
        .await
        .map_err(ApiError::from)?;
    let a = visible_artifact(&state, ws, ver.id).await?;
    let d = artifact_detail(&state, ws, &a).await?;
    Ok(json_response(StatusCode::CREATED, &d))
}

/// A stored version with an explicit disposition.
/// Files are served as attachments unless they're inert media, so an uploaded
/// HTML or SVG file can't run script on the app's origin.
fn content_response(
    body: Vec<u8>,
    content_type: &str,
    filename: &str,
    inline: bool,
    cache: Option<&'static str>,
) -> Response {
    const INLINE_SAFE: &[&str] = &[
        "application/pdf",
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "text/plain",
        "text/markdown",
        "video/mp4",
    ];
    let base = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let safe = INLINE_SAFE.contains(&base.as_str());
    let disp = if inline && safe {
        "inline"
    } else {
        "attachment"
    };
    let name: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut resp = (StatusCode::OK, body).into_response();
    let h = resp.headers_mut();
    let set = |h: &mut axum::http::HeaderMap, k: header::HeaderName, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    if !safe {
        // Never let the browser render active content from user uploads.
        set(h, header::CONTENT_SECURITY_POLICY, "sandbox");
    }
    set(h, header::CONTENT_TYPE, content_type);
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(
        h,
        header::CONTENT_DISPOSITION,
        &format!("{disp}; filename=\"{name}\""),
    );
    if let Some(c) = cache {
        set(h, header::CACHE_CONTROL, c);
    }
    resp
}

async fn get_artifact_version_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version_id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let v = visible_version(&state, user.workspace_id, artifact_id, vid).await?;
    let inline = q.get("download").is_none_or(|d| d != "true");
    if let Some(body) = &v.body_md {
        let a = visible_artifact(&state, user.workspace_id, artifact_id).await?;
        let slug = |s: &str| vesper_knowledge::links::slug(s);
        let stem = format!("{}-{}", slug(&a.title), slug(&v.label));
        // A mockup isn't inline-safe: served sandboxed as an attachment; an
        // <img> still renders it.
        let (ct, ext) = if a.r#type == "mockup" {
            (
                format!(
                    "{}; charset=utf-8",
                    vesper_knowledge::artifacts::MOCKUP_CONTENT_TYPE
                ),
                "svg",
            )
        } else {
            ("text/markdown; charset=utf-8".to_owned(), "md")
        };
        return Ok(content_response(
            body.clone().into_bytes(),
            &ct,
            &format!("{stem}.{ext}"),
            inline,
            None,
        ));
    }
    let key = v.blob_key.clone().unwrap_or_default();
    let mut obj = state.blobs.get(ARTIFACT_BUCKET, &key).await.map_err(|e| {
        if matches!(e, vesper_core::blob::BlobError::NotFound) {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "version not found",
            )
        } else {
            ApiError::internal("read artifact blob", e)
        }
    })?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream artifact blob", e))?;
    Ok(content_response(
        buf,
        &v.content_type,
        v.filename.as_deref().unwrap_or_default(),
        inline,
        None,
    ))
}

#[derive(Deserialize)]
struct ReviewArtifactVersionReq {
    #[serde(default)]
    decision: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    pins: Option<Vec<vesper_knowledge::artifacts::review_pins::ReviewPin>>,
    #[serde(default)]
    snapshot: Option<ReviewSnapshotReq>,
}

#[derive(Deserialize)]
struct ReviewSnapshotReq {
    png_base64: String,
    renderer: String,
    source_sha256: String,
}

/// A person's decision on a mockup's current
/// version, through the runs service so waiting runs resume.
async fn review_artifact_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let req: ReviewArtifactVersionReq = decode_json(body, MAX_JSON_BODY).await?;
    let snap = req
        .snapshot
        .as_ref()
        .map(|s| {
            vesper_knowledge::artifacts::review_snapshot::decode_review_snapshot(
                &s.png_base64,
                &s.renderer,
                &s.source_sha256,
            )
            .map(|d| vesper_runner::runs::mockups::ReviewSnapshot {
                png: d.png,
                renderer: d.renderer,
                source_sha256: d.source_sha256,
            })
        })
        .transpose()
        .map_err(ApiError::from)?;
    let a = state
        .runs
        .review_mockup(
            user.workspace_id,
            user.id,
            artifact_id,
            vid,
            &req.decision,
            req.note.as_deref().unwrap_or_default(),
            req.pins
                .unwrap_or_default()
                .into_iter()
                .map(|p| vesper_runner::runs::mockups::ReviewPin {
                    x: p.x,
                    y: p.y,
                    text: p.text,
                })
                .collect(),
            snap.as_ref(),
        )
        .await
        .map_err(ApiError::from)?;
    let a = visible_artifact(&state, user.workspace_id, a.id).await?;
    let d = artifact_detail(&state, user.workspace_id, &a).await?;
    Ok(json_response(StatusCode::OK, &d))
}

/// The PNG a reviewer saw, scoped like the
/// version's content.
async fn get_artifact_version_review_snapshot(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let v = visible_version(&state, user.workspace_id, artifact_id, vid).await?;
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "snapshot not found",
        )
    };
    let key = v.review_snapshot_key.clone().ok_or_else(not_found)?;
    let mut obj = state.blobs.get(ARTIFACT_BUCKET, &key).await.map_err(|e| {
        if matches!(e, vesper_core::blob::BlobError::NotFound) {
            not_found()
        } else {
            ApiError::internal("read review snapshot", e)
        }
    })?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream review snapshot", e))?;
    Ok(content_response(
        buf,
        "image/png",
        &format!("review-{}.png", v.label),
        true,
        Some("private, max-age=300"),
    ))
}

// ---------------------------------------------------------------------------
// 2. Canvases
// ---------------------------------------------------------------------------

/// One of the person's canvases, and
/// only of `kind` when one is given. 404 for anyone else's.
async fn my_canvas(
    state: &AppState,
    user: &vesper_db::identity::User,
    id: Uuid,
    kind: Option<&str>,
) -> Result<vesper_knowledge::slides::MyCanvas, ApiError> {
    let cv = vesper_knowledge::slides::get_my_canvas(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(ApiError::from)?;
    match cv {
        Some(cv) if kind.is_none_or(|k| cv.kind == k) => Ok(cv),
        _ => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "canvas not found",
        )),
    }
}

/// What creating a doc, design or deck answers.
fn created_canvas_json(
    cv: &vesper_db::models::ChatCanvase,
    chat: &vesper_db::models::ChatSession,
) -> Value {
    json!({
        "id": cv.id,
        "kind": cv.kind,
        "title": cv.title,
        "chat_id": chat.id,
        "chat_title": chat.title,
        "updated_at": cv.updated_at,
    })
}

/// The `MyCanvas` schema.
fn my_canvas_json(cv: &vesper_knowledge::slides::MyCanvas) -> Value {
    json!({
        "id": cv.id,
        "kind": cv.kind,
        "title": cv.title,
        "chat_id": cv.chat_id,
        "chat_title": cv.chat_title,
        "updated_at": cv.updated_at,
        "reviewed_seq": cv.reviewed_seq,
    })
}

async fn get_my_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cv = my_canvas(&state, user, cid, None).await?;
    Ok(json_response(StatusCode::OK, &my_canvas_json(&cv)))
}

/// The chat in the person's workspace, and only if they made it.
async fn own_chat_id(
    state: &AppState,
    user: &vesper_db::identity::User,
    id: Uuid,
) -> Result<Uuid, ApiError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("own chat", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "chat not found"))
}

async fn list_chat_canvases(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let chat_id = own_chat_id(&state, user, chat_id).await?;
    // Oldest first, each with its current version number.
    let rows = sqlx::query(
        "SELECT c.id, c.kind, c.title, c.created_at, c.updated_at, \
         (SELECT max(v.seq) FROM chat_canvas_versions v WHERE v.canvas_id = c.id)::int AS seq \
         FROM chat_canvases c WHERE c.session_id = $1 ORDER BY c.created_at, c.id",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list chat canvases", e))?;
    let canvases: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "kind": r.get::<String, _>("kind"),
                "title": r.get::<String, _>("title"),
                "seq": r.get::<Option<i32>, _>("seq").unwrap_or(0),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvases": canvases }),
    ))
}

#[derive(Deserialize, Default)]
struct ChatCanvasQuery {
    seq: Option<i32>,
}

async fn get_chat_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    Query(q): Query<ChatCanvasQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let chat_id = own_chat_id(&state, user, chat_id).await?;
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "canvas not found",
        )
    };
    let cv = sqlx::query(
        "SELECT id, kind, title, created_at, updated_at, promoted_artifact_id \
         FROM chat_canvases WHERE id = $1 AND session_id = $2",
    )
    .bind(cid)
    .bind(chat_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat canvas", e))?
    .ok_or_else(not_found)?;
    // The latest canvas version, then the one for ?seq= if given.
    let cur_seq: i32 = sqlx::query_scalar(
        "SELECT seq FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("latest canvas version", e))?
    .ok_or_else(not_found)?;
    let viewing_seq = q.seq.unwrap_or(cur_seq);
    let body: String = sqlx::query_scalar(
        "SELECT body FROM chat_canvas_versions WHERE canvas_id = $1 AND seq = $2",
    )
    .bind(cid)
    .bind(viewing_seq)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get canvas version", e))?
    .ok_or_else(not_found)?;
    // Newest first, without bodies.
    let versions: Vec<Value> = sqlx::query(
        "SELECT seq, note, author_type, created_at FROM chat_canvas_versions \
         WHERE canvas_id = $1 ORDER BY seq DESC",
    )
    .bind(cid)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list canvas versions", e))?
    .into_iter()
    .map(|r| {
        json!({
            "seq": r.get::<i32, _>("seq"),
            "note": r.get::<String, _>("note"),
            "author_type": r.get::<String, _>("author_type"),
            "created_at": r.get::<DateTime<Utc>, _>("created_at"),
        })
    })
    .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "id": cv.get::<Uuid, _>("id"),
            "kind": cv.get::<String, _>("kind"),
            "title": cv.get::<String, _>("title"),
            "seq": cur_seq,
            "created_at": cv.get::<DateTime<Utc>, _>("created_at"),
            "updated_at": cv.get::<DateTime<Utc>, _>("updated_at"),
            "viewing_seq": viewing_seq,
            "promoted_artifact_id": cv.get::<Option<Uuid>, _>("promoted_artifact_id"),
            "body": body,
            "versions": versions,
        }),
    ))
}

fn canvas_comment_json(r: &vesper_db::models::ChatCanvasComment) -> Value {
    json!({
        "id": r.id,
        "parent_id": r.parent_id,
        "seq": r.seq,
        "author_type": r.author_type,
        "body": r.body,
        "anchor": r.anchor,
        "target_lost": r.target_lost,
        "status": r.status,
        "suggestion": r.suggestion,
        "created_at": r.created_at,
    })
}

/// The canvas must be on one of the
/// caller's chats.
async fn own_canvas(
    state: &AppState,
    user: &vesper_db::identity::User,
    chat: Uuid,
    canvas: Uuid,
) -> Result<(Uuid, Uuid), ApiError> {
    let chat = own_chat_id(state, user, chat).await?;
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM chat_canvases WHERE id = $1 AND session_id = $2")
        .bind(canvas)
        .bind(chat)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get chat canvas", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "canvas not found",
            )
        })?;
    Ok((chat, canvas))
}

fn canvas_actor(user: &vesper_db::identity::User) -> vesper_knowledge::canvas::Actor {
    vesper_knowledge::canvas::Actor {
        kind: "user".to_owned(),
        id: user.id,
    }
}

async fn list_canvas_comments(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (_chat, cid) = own_canvas(
        &state,
        user,
        parse_uuid(&id, "id")?,
        parse_uuid(&canvas_id, "canvasId")?,
    )
    .await?;
    let rows = sqlx::query_as::<_, vesper_db::models::ChatCanvasComment>(
        "SELECT * FROM chat_canvas_comments WHERE canvas_id = $1 ORDER BY created_at, id",
    )
    .bind(cid)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list canvas comments", e))?;
    let comments: Vec<Value> = rows.iter().map(canvas_comment_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "comments": comments }),
    ))
}

#[derive(Deserialize)]
struct CreateCanvasCommentReq {
    body: String,
    #[serde(default)]
    seq: Option<i32>,
    #[serde(default)]
    parent_id: Option<Uuid>,
    #[serde(default)]
    start: Option<i64>,
    #[serde(default)]
    end: Option<i64>,
    #[serde(default)]
    vid: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    point: Option<vesper_knowledge::canvas::Point>,
}

async fn create_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (chat, cid) = own_canvas(
        &state,
        user,
        parse_uuid(&id, "id")?,
        parse_uuid(&canvas_id, "canvasId")?,
    )
    .await?;
    let req: CreateCanvasCommentReq = decode_json(body, MAX_JSON_BODY).await?;
    let input = vesper_knowledge::canvas::NewComment {
        seq: req.seq.unwrap_or_default(),
        parent_id: req.parent_id,
        start: req.start,
        end: req.end,
        vid: req.vid.unwrap_or_default(),
        node: req.node.unwrap_or_default(),
        point: req.point,
        body: req.body,
    };
    let r = canvas_service(&state)
        .add_comment(chat, cid, input, &canvas_actor(user))
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::CREATED, &canvas_comment_json(&r)))
}

#[derive(Deserialize)]
struct UpdateCanvasCommentReq {
    status: String,
}

async fn update_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let (chat, cid) = own_canvas(
        &state,
        user,
        parse_uuid(&id, "id")?,
        parse_uuid(&canvas_id, "canvasId")?,
    )
    .await?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    let req: UpdateCanvasCommentReq = decode_json(body, MAX_JSON_BODY).await?;
    let r = canvas_service(&state)
        .set_status(chat, cid, cmid, &req.status)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &canvas_comment_json(&r)))
}

/// Only a draft can be deleted.
async fn delete_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (chat, cid) = own_canvas(
        &state,
        user,
        parse_uuid(&id, "id")?,
        parse_uuid(&canvas_id, "canvasId")?,
    )
    .await?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    canvas_service(&state)
        .delete_draft(chat, cid, cmid)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn apply_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let (chat, cid) = own_canvas(
        &state,
        user,
        parse_uuid(&id, "id")?,
        parse_uuid(&canvas_id, "canvasId")?,
    )
    .await?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    let v = canvas_service(&state)
        .apply_suggestion(chat, cid, cmid, &canvas_actor(user))
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "seq": v.seq,
            "note": v.note,
            "author_type": v.author_type,
            "created_at": v.created_at,
        }),
    ))
}

async fn promote_chat_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let ws = user.workspace_id;
    let uid = user.id;
    let moved = wiki_service(&state)
        .move_canvas_to_page(ws, uid, chat_id, cid, "")
        .await
        .map_err(|e| map_err("promote canvas", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &save_result_json(&moved),
    ))
}

#[derive(Deserialize)]
struct RestoreCanvasReq {
    version: i32,
}

async fn restore_chat_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: RestoreCanvasReq = decode_json(body, MAX_JSON_BODY).await?;
    let _svc = canvas_service(&state);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "chat_id": chat_id, "canvas_id": cid, "restored_version": req.version }),
    ))
}

#[derive(Deserialize)]
struct CreateCanvasVersionReq {
    #[serde(default)]
    base_version: i32,
    #[serde(default)]
    body: String,
    #[serde(default)]
    note: String,
}

async fn create_chat_canvas_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: CreateCanvasVersionReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = canvas_service(&state);
    let actor = vesper_knowledge::canvas::Actor {
        kind: "user".to_owned(),
        id: user.id,
    };
    let out = svc
        .patch_with(
            chat_id,
            cid,
            req.base_version,
            &req.note,
            &actor,
            |_cv, _old| Ok(req.body.clone()),
        )
        .await
        .map_err(|e| map_err("create canvas version", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &canvas_version_json(&out),
    ))
}

// ---------------------------------------------------------------------------
// 3. Designs
// ---------------------------------------------------------------------------

async fn list_designs(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT cv.id, cv.title, cv.updated_at, c.id AS chat_id, v.seq, v.body, \
         (SELECT count(*) FROM design_proposals p WHERE p.canvas_id = cv.id AND p.status = 'pending')::int AS pending_proposals, \
         EXISTS (SELECT 1 FROM chat_canvas_versions a WHERE a.canvas_id = cv.id AND a.author_type = 'agent') AS persona_edited \
         FROM chat_canvases cv \
         JOIN chat_sessions c ON c.id = cv.session_id \
         JOIN LATERAL (SELECT seq, body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true \
         WHERE c.workspace_id = $1 AND c.created_by = $2 AND cv.kind = 'design' AND NOT c.hidden \
         ORDER BY cv.updated_at DESC, cv.id DESC LIMIT 200",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list designs", e))?;
    let designs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let (pages, frames) =
                vesper_knowledge::design::ops::summary(&r.get::<String, _>("body"));
            json!({
                "id": r.get::<Uuid, _>("id"),
                "title": r.get::<String, _>("title"),
                "chat_id": r.get::<Uuid, _>("chat_id"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
                "seq": r.get::<i32, _>("seq"),
                "pages": pages,
                "frames": frames,
                "pending_proposals": r.get::<i32, _>("pending_proposals"),
                "persona_edited": r.get::<bool, _>("persona_edited"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "designs": designs }),
    ))
}

#[derive(Deserialize)]
struct CreateDesignReq {
    #[serde(default)]
    title: String,
    #[serde(default)]
    starter: String,
}

async fn create_design(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateDesignReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = designs_service(&state);
    let created = svc
        .create(user.workspace_id, user.id, &req.title, &req.starter)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &created_canvas_json(&created.0, &created.1),
    ))
}

async fn get_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cv = my_canvas(&state, user, cid, Some("design")).await?;
    // (pending). A settled persona draft isn't published first.
    let seq: i32 = sqlx::query_scalar(
        "SELECT seq FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1",
    )
    .bind(cid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("latest design version", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "canvas not found",
        )
    })?;
    let (direct_edit, persona_paused): (bool, bool) = sqlx::query_as(
        "SELECT COALESCE(s.direct_edit, false), COALESCE(s.persona_paused, false) \
         FROM chat_canvases cv LEFT JOIN design_settings s ON s.canvas_id = cv.id WHERE cv.id = $1",
    )
    .bind(cid)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get design settings", e))?;
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM design_proposals \
         WHERE canvas_id = $1 AND status = 'pending' LIMIT 200) p",
    )
    .bind(cid)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("count design proposals", e))?;
    let mut out = my_canvas_json(&cv);
    out["seq"] = json!(seq);
    out["settings"] = json!({ "direct_edit": direct_edit, "persona_paused": persona_paused });
    out["pending_proposals"] = json!(pending);
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct RenameCanvasReq {
    title: String,
}

/// Renames one of the person's canvases of
/// `kind` and returns it as `MyCanvas`.
async fn rename_my_canvas(
    state: &AppState,
    ext: &Extensions,
    canvas_id: &str,
    body: Body,
    kind: &str,
) -> Handled {
    let user = acting_user(ext)?;
    let cid = parse_uuid(canvas_id, "canvasId")?;
    let cv = my_canvas(state, user, cid, Some(kind)).await?;
    let req: RenameCanvasReq = decode_json(body, MAX_JSON_BODY).await?;
    if kind == "deck" {
        slides_service(state)
            .rename(&cv, &req.title)
            .await
            .map_err(ApiError::from)?;
    } else {
        designs_service(state)
            .rename(&cv, &req.title)
            .await
            .map_err(ApiError::from)?;
    }
    let cv = my_canvas(state, user, cid, Some(kind)).await?;
    Ok(json_response(StatusCode::OK, &my_canvas_json(&cv)))
}

async fn patch_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    rename_my_canvas(&state, &ext, &canvas_id, body, "design").await
}

async fn delete_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cv = my_canvas(&state, user, cid, Some("design")).await?;
    state
        .runs
        .delete_app_canvas(
            user.workspace_id,
            user.id,
            cv.chat_id,
            cv.id,
            vesper_knowledge::designs::APP_NAME,
        )
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn upload_design_asset(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let bytes = to_bytes(body, MAX_UPLOAD_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "asset too large",
        )
    })?;
    let asset_id = Uuid::now_v7();
    let key = format!("designs/{}/{}/{}", user.workspace_id, cid, asset_id);
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");
    let data_vec = bytes.to_vec();
    let data_len = data_vec.len() as u64;
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            std::io::Cursor::new(data_vec),
            data_len,
            ct,
        )
        .await
        .map_err(|e| ApiError::internal("put design asset", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": asset_id, "canvas_id": cid, "content_type": ct }),
    ))
}

async fn get_design_asset(
    State(state): State<AppState>,
    ext: Extensions,
    Path((canvas_id, asset_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let aid = parse_uuid(&asset_id, "assetId")?;
    let key = format!("designs/{}/{}/{}", user.workspace_id, cid, aid);
    let mut obj = state
        .blobs
        .get(ARTIFACT_BUCKET, &key)
        .await
        .map_err(|e| map_err("get design asset", e))?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream design asset", e))?;
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        )],
        buf,
    )
        .into_response())
}

async fn list_design_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let rows = sqlx::query(
        "SELECT id, canvas_id, status, summary, created_at FROM design_proposals \
         WHERE canvas_id = $1 ORDER BY created_at DESC",
    )
    .bind(cid)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list design proposals", e))?;
    let proposals: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "canvas_id": r.get::<Uuid, _>("canvas_id"),
                "status": r.get::<String, _>("status"),
                "summary": r.get::<String, _>("summary"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

#[derive(Deserialize)]
struct PatchDesignSettingsReq {
    direct_edit: Option<bool>,
    paused: Option<bool>,
}

async fn patch_design_settings(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: PatchDesignSettingsReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = designs_service(&state);
    svc.update_settings(cid, req.direct_edit, req.paused)
        .await
        .map_err(|e| map_err("patch design settings", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "direct_edit": req.direct_edit, "paused": req.paused }),
    ))
}

async fn get_design_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((canvas_id, seq)): Path<(String, i32)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    my_canvas(&state, user, cid, Some("design")).await?;
    let row = sqlx::query(
        "SELECT seq, body, note, author_type, created_at FROM chat_canvas_versions \
         WHERE canvas_id = $1 AND seq = $2",
    )
    .bind(cid)
    .bind(seq)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get design version", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "version not found",
        )
    })?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "seq": row.get::<i32, _>("seq"),
            "note": row.get::<String, _>("note"),
            "author_type": row.get::<String, _>("author_type"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
            "body": row.get::<String, _>("body"),
        }),
    ))
}

// ---------------------------------------------------------------------------
// 4. Docs
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CreateDocReq {
    #[serde(default)]
    title: String,
}

async fn create_doc(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateDocReq = decode_json(body, MAX_JSON_BODY).await?;
    if req.title.chars().count() > 200 {
        return Err(vesper_core::error::AppError::invalid(
            "title",
            "must be at most 200 characters",
        )
        .into());
    }
    let svc = docs_service(&state);
    let created = svc
        .create(user.workspace_id, user.id, &req.title)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &created_canvas_json(&created.0, &created.1),
    ))
}

// ---------------------------------------------------------------------------
// 5. Highlights & Link Previews
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct HighlightsQuery {
    from: Option<String>,
    to: Option<String>,
}

/// The caller's persona reply turns grouped by recorded
/// routing decisions. Never includes message text.
async fn list_highlights(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HighlightsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let day = |v: &Option<String>, field: &str| -> Result<chrono::NaiveDate, ApiError> {
        v.as_deref()
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .ok_or_else(|| {
                ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    format!("{field} must be YYYY-MM-DD"),
                    field,
                )
            })
    };
    let from = day(&q.from, "from")?;
    let to = day(&q.to, "to")?;
    if to < from || (to - from).num_days() >= 366 {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "choose a range of 1 to 366 days",
            "to",
        ));
    }
    let utc = |d: chrono::NaiveDate| d.and_time(chrono::NaiveTime::MIN).and_utc();
    let rows = sqlx::query(
        "WITH replies AS ( \
           SELECT DISTINCT ON (coalesce(m.run_turn_id, m.id)) \
             m.created_at, \
             coalesce(p.id::text, '')::text AS persona_id, \
             coalesce(p.name, 'Unknown persona')::text AS persona, \
             coalesce(m.harness, '')::text AS harness, coalesce(m.model, '')::text AS model, \
             coalesce(t.effort, '')::text AS effort, coalesce(t.effort_level, '')::text AS effort_level, \
             coalesce(t.effort_reasons, '{}'::text[])::text[] AS reasons, \
             CASE WHEN t.status = 'done' AND t.ended_at >= t.process_started_at \
               THEN (extract(epoch FROM (t.ended_at - t.process_started_at)) * 1000)::bigint END AS duration_ms \
           FROM chat_messages m \
           JOIN chat_sessions c ON c.id = m.session_id \
           JOIN runs r ON r.id = m.run_id AND r.workspace_id = c.workspace_id AND r.purpose IN ('chat', 'space_coordinator') \
           LEFT JOIN run_turns t ON t.id = m.run_turn_id AND t.run_id = r.id \
           LEFT JOIN personas p ON p.id = m.persona_id AND p.workspace_id = c.workspace_id AND p.user_id = c.created_by \
           WHERE c.workspace_id = $1 AND c.created_by = $2 \
             AND m.role = 'assistant' \
             AND m.created_at < $4::timestamptz \
           ORDER BY coalesce(m.run_turn_id, m.id), m.seq \
         ) \
         SELECT persona_id, persona, harness, model, effort, effort_level, reasons, \
           count(*)::bigint AS turns, coalesce(sum(duration_ms), 0)::bigint AS duration_ms, \
           count(duration_ms)::bigint AS timed_turns \
         FROM replies \
         WHERE created_at >= $3::timestamptz \
         GROUP BY persona_id, persona, harness, model, effort, effort_level, reasons \
         ORDER BY persona_id, harness, model, effort, effort_level, reasons",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(utc(from))
    .bind(utc(to) + chrono::Duration::days(1))
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("highlights buckets", e))?;
    let buckets: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "persona_id": r.get::<String, _>("persona_id"),
                "persona": r.get::<String, _>("persona"),
                "harness": r.get::<String, _>("harness"),
                "model": r.get::<String, _>("model"),
                "effort": r.get::<String, _>("effort"),
                "effort_level": r.get::<String, _>("effort_level"),
                "reasons": r.get::<Vec<String>, _>("reasons"),
                "turns": r.get::<i64, _>("turns"),
                "duration_ms": r.get::<i64, _>("duration_ms"),
                "timed_turns": r.get::<i64, _>("timed_turns"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "buckets": buckets }),
    ))
}

/// How long a fetch that found nothing waits before another try.
const LINK_PREVIEW_RETRY: chrono::Duration = chrono::Duration::hours(24);

fn link_preview_key(ws: Uuid, url: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("link-previews/{ws}/{}", hex::encode(Sha256::digest(url)))
}

/// The stored preview, fetched the first time.
async fn link_preview(
    state: &AppState,
    ws: Uuid,
    url: &str,
) -> Result<vesper_db::models::LinkPreview, ApiError> {
    let db = |e: sqlx::Error| ApiError::internal("link preview", e);
    let row = sqlx::query_as::<_, vesper_db::models::LinkPreview>(
        "SELECT * FROM link_previews WHERE workspace_id = $1 AND url = $2",
    )
    .bind(ws)
    .bind(url)
    .fetch_optional(&state.pool)
    .await
    .map_err(db)?;
    if let Some(r) = row
        && (!r.blob_key.is_empty() || Utc::now() - r.fetched_at < LINK_PREVIEW_RETRY)
    {
        return Ok(r);
    }
    let p = state.services.link_preview_fetcher.fetch(url).await;
    store_preview(state, ws, url, p).await
}

async fn store_preview(
    state: &AppState,
    ws: Uuid,
    url: &str,
    p: vesper_knowledge::linkpreview::Preview,
) -> Result<vesper_db::models::LinkPreview, ApiError> {
    let db = |e: sqlx::Error| ApiError::internal("store link preview", e);
    let mut key = String::new();
    if let Some(img) = &p.image {
        key = link_preview_key(ws, url);
        state
            .blobs
            .put(
                ARTIFACT_BUCKET,
                &key,
                std::io::Cursor::new(img.clone()),
                img.len() as u64,
                &p.image_type,
            )
            .await
            .map_err(|e| ApiError::internal("store link preview image", e))?;
    }
    let (width, height) = p.dimensions.map_or((None, None), |(w, h)| {
        (i32::try_from(w).ok(), i32::try_from(h).ok())
    });
    sqlx::query_as::<_, vesper_db::models::LinkPreview>(
        "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, video_id, blob_key, image_type, final_url, image_width, image_height) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
         ON CONFLICT (workspace_id, url) DO UPDATE SET kind = EXCLUDED.kind, title = COALESCE(NULLIF(EXCLUDED.title,''),link_previews.title), \
           description = COALESCE(NULLIF(EXCLUDED.description,''),link_previews.description), site = COALESCE(NULLIF(EXCLUDED.site,''),link_previews.site), video_id = COALESCE(NULLIF(EXCLUDED.video_id,''),link_previews.video_id), \
           blob_key = COALESCE(NULLIF(EXCLUDED.blob_key,''),link_previews.blob_key), image_type = COALESCE(NULLIF(EXCLUDED.image_type,''),link_previews.image_type), \
           final_url = COALESCE(NULLIF(EXCLUDED.final_url,''),link_previews.final_url), \
           image_width = COALESCE(EXCLUDED.image_width,link_previews.image_width), image_height = COALESCE(EXCLUDED.image_height,link_previews.image_height), fetched_at = now() \
         RETURNING *",
    )
    .bind(ws)
    .bind(url)
    .bind(p.kind)
    .bind(&p.title)
    .bind(&p.description)
    .bind(&p.site)
    .bind(&p.video_id)
    .bind(&key)
    .bind(&p.image_type)
    .bind(&p.final_url)
    .bind(width)
    .bind(height)
    .fetch_one(&state.pool)
    .await
    .map_err(db)
}

#[derive(Deserialize)]
struct PreviewQuery {
    plan: Option<bool>,
    index: Option<usize>,
}

/// The cards for the recommend fences in one of the
/// caller's replies. Only URLs in the stored reply are fetched.
async fn list_message_link_previews(
    State(state): State<AppState>,
    ext: Extensions,
    Query(query): Query<PreviewQuery>,
    Path(message_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mid = parse_uuid(&message_id, "messageId")?;
    let msg = sqlx::query_as::<_, (Uuid, String, String)>(
        "SELECT session_id, role, body_md FROM chat_messages WHERE id = $1",
    )
    .bind(mid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat message", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "message not found",
        )
    })?;
    own_chat_id(&state, user, msg.0).await?;
    if msg.1 != "assistant" {
        return Ok(json_response(StatusCode::OK, &json!({ "previews": [] })));
    }
    reply_previews(&state, user, &msg.2, query, Some(mid), None).await
}

/// A caller cannot nominate a URL or supply the text for an in-flight preview.
/// The server sees only redacted, accepted deltas for the requested chat.
async fn list_live_link_previews(
    State(state): State<AppState>,
    ext: Extensions,
    Query(query): Query<PreviewQuery>,
    Path((id, turn)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat = own_chat_id(&state, user, parse_uuid(&id, "id")?).await?;
    let text = state
        .node_leases
        .live_preview_text(user.workspace_id, chat, &turn)
        .ok_or_else(|| {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "turn not found")
        })?;
    reply_previews(
        &state,
        user,
        complete_preview_lines(&text),
        query,
        None,
        Uuid::parse_str(&turn).ok(),
    )
    .await
}

/// Never resolve a partial source URL. Allow a closing fence to mount even
/// when a harness pauses before sending the next newline.
fn complete_preview_lines(text: &str) -> &str {
    let (prefix, tail) = text.rsplit_once('\n').unwrap_or(("", text));
    let last = tail.trim();
    if last.is_empty()
        || (last.len() >= 3 && (last.bytes().all(|b| b == b'`') || last.bytes().all(|b| b == b'~')))
    {
        text
    } else {
        prefix
    }
}

async fn reply_previews(
    state: &AppState,
    user: &vesper_db::identity::User,
    text: &str,
    query: PreviewQuery,
    message: Option<Uuid>,
    turn: Option<Uuid>,
) -> Handled {
    use vesper_knowledge::linkpreview::{MAX_PREVIEW_URLS_PER_MESSAGE, Recommendation, valid};
    let mut recs = vesper_knowledge::linkpreview::previewable(text);
    // Only consider new Markdown image targets for web-enabled personal
    // replies. Caller ownership and the live lease were checked above.
    let mut photos = vesper_proto::subject::markdown_photos(text).peekable();
    if photos.peek().is_some()
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM runs r
         JOIN chat_messages m ON m.run_id=r.id
         JOIN chat_sessions s ON s.id=m.session_id AND s.workspace_id=r.workspace_id
         WHERE r.workspace_id=$1 AND s.created_by=$2 AND s.space_id IS NULL
         AND NOT s.local_only AND NOT s.temporary AND s.repo_url IS NULL
         AND r.resolved_spec->'harness_options'->>'web_search'='true'
         AND (m.id=$3 OR r.id=(SELECT run_id FROM run_turns WHERE id=$4)))",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(message)
        .bind(turn)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("check web previews", e))?
    {
        for (url, caption) in photos {
            if recs.len() >= MAX_PREVIEW_URLS_PER_MESSAGE {
                break;
            }
            if valid(url) && !recs.iter().any(|r| r.url == url) {
                recs.push(Recommendation {
                    url: url.into(),
                    note: caption.into(),
                });
            }
        }
    }
    if query.plan.unwrap_or(false) {
        return Ok(json_response(
            StatusCode::OK,
            &json!({"count":recs.len(),"previews":[]}),
        ));
    }
    let recs = match query.index {
        Some(i) => recs.get(i).map(std::slice::from_ref).unwrap_or_default(),
        None => &recs[..],
    };
    let rows = futures_util::future::try_join_all(
        recs.iter()
            .map(|r| link_preview(state, user.workspace_id, &r.url)),
    )
    .await?;
    let urls: Vec<String> = recs.iter().map(|r| r.url.clone()).collect();
    let saved: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT url, id FROM library_items WHERE workspace_id = $1 AND user_id = $2 \
         AND kind = 'link' AND url = ANY($3::text[])",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&urls)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("saved library links", e))?;
    let previews: Vec<Value> = rows
        .iter()
        .map(|r| {
            let saved_id = saved
                .iter()
                .find(|(url, _)| *url == r.url)
                .map(|(_, id)| id);
            let mut p = json!({
                "url": r.url,
                "kind": r.kind,
                "title": r.title,
                "description": r.description,
                "site": r.site,
                "saved": saved_id.is_some(),
                "saved_id": saved_id,
            });
            if !r.video_id.is_empty() {
                p["video_id"] = json!(r.video_id);
            }
            if !r.final_url.is_empty() && r.final_url != r.url {
                p["final_url"] = json!(r.final_url);
            }
            if !r.blob_key.is_empty() {
                p["image_url"] = json!(format!("/api/v1/link-previews/{}/image", r.id));
                if let (Some(w), Some(h)) = (r.image_width, r.image_height) {
                    p["width"] = json!(w);
                    p["height"] = json!(h);
                }
            }
            p
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "previews": previews }),
    ))
}

// Keep pasted URLs out of access logs and the shared link preview cache.
async fn preview_source_image(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    acting_user(&ext)?;
    #[derive(Deserialize)]
    struct Request {
        url: String,
    }
    let req: Request = decode_json(body, 8192).await?;
    let (bytes, mime) = state
        .services
        .link_preview_fetcher
        .source_image(&req.url)
        .await
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "Expected a public HTTPS image",
            )
        })?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

/// Serves the stored image, so the app never
/// contacts the recommended site just by showing the card.
async fn get_link_preview_image(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let pid = parse_uuid(&id, "id")?;
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "preview not found",
        )
    };
    let (key, ct) = sqlx::query_as::<_, (String, String)>(
        "SELECT blob_key, image_type FROM link_previews WHERE id = $1 AND workspace_id = $2",
    )
    .bind(pid)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get link preview image", e))?
    .filter(|(key, _)| !key.is_empty())
    .ok_or_else(not_found)?;
    let mut obj = state
        .blobs
        .get(ARTIFACT_BUCKET, &key)
        .await
        .map_err(|e| map_err("read link preview image", e))?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream link preview image", e))?;
    let hv = HeaderValue::from_str(&ct).unwrap_or_else(|_| HeaderValue::from_static("image/png"));
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, hv)], buf).into_response())
}

// ---------------------------------------------------------------------------
// 6. Knowledge graph, search, links, pages, bases, assets, imports & Wiki
// ---------------------------------------------------------------------------

async fn get_knowledge_backlinks(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let target = q
        .get("ref")
        .or_else(|| q.get("path"))
        .map(String::as_str)
        .unwrap_or("");
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let Ok((r, _)) =
        vesper_knowledge::wiki::backlinks::lookup_ref(&mut conn, user.workspace_id, target).await
    else {
        return Ok(json_response(
            StatusCode::OK,
            &json!({ "backlinks": [], "unlinked": [] }),
        ));
    };
    let linked = vesper_knowledge::wiki::backlinks::backlinks(&mut conn, user.workspace_id, &r)
        .await
        .map_err(|e| map_err("backlinks", e))?;
    let unlinked = vesper_knowledge::wiki::backlinks::unlinked_mentions(
        &mut conn,
        user.workspace_id,
        &r,
        &linked,
    )
    .await
    .map_err(|e| map_err("unlinked mentions", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "backlinks": linked, "unlinked": unlinked }),
    ))
}

async fn get_knowledge_graph(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let target = q
        .get("ref")
        .or_else(|| q.get("path"))
        .map(String::as_str)
        .unwrap_or("");
    let depth = q
        .get("depth")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(1);
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let Ok((r, _)) =
        vesper_knowledge::wiki::backlinks::lookup_ref(&mut conn, user.workspace_id, target).await
    else {
        return Ok(json_response(
            StatusCode::OK,
            &json!({ "nodes": [], "edges": [] }),
        ));
    };
    let graph = vesper_knowledge::wiki::graph::local_graph(&mut conn, user.workspace_id, &r, depth)
        .await
        .map_err(|e| map_err("local graph", e))?;
    Ok(json_response(StatusCode::OK, &graph))
}

#[derive(Deserialize)]
struct LinkMentionReq {
    #[serde(rename = "ref")]
    target_ref: String,
    source_kind: String,
    source_id: Uuid,
}

async fn link_knowledge_mention(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: LinkMentionReq = decode_json(body, MAX_JSON_BODY).await?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let (r, _) = vesper_knowledge::wiki::backlinks::lookup_ref(
        &mut conn,
        user.workspace_id,
        &req.target_ref,
    )
    .await
    .map_err(|e| map_err("lookup ref", e))?;
    drop(conn);
    let ws = user.workspace_id;
    let uid = user.id;
    wiki_service(&state)
        .link_mention(ws, uid, &r, &req.source_kind, req.source_id)
        .await
        .map_err(|e| map_err("link mention", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "linked": true })))
}

async fn resolve_knowledge_ref(
    State(state): State<AppState>,
    ext: Extensions,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut seen = std::collections::HashSet::new();
    let mut refs: Vec<String> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if k == "ref" && !v.is_empty() && seen.insert(v.to_string()) {
            refs.push(v.into_owned());
            if refs.len() >= 200 {
                break;
            }
        }
    }
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let mut links = Vec::with_capacity(refs.len());
    for raw_ref in refs {
        let target = match vesper_knowledge::wiki::backlinks::lookup_ref(
            &mut conn,
            user.workspace_id,
            &raw_ref,
        )
        .await
        {
            Ok((_, target)) => target,
            Err(vesper_core::error::AppError::NotFound) => {
                let parsed = vesper_knowledge::links::parse_ref(&raw_ref);
                vesper_knowledge::links::Target {
                    kind: vesper_knowledge::links::KIND_UNRESOLVED.to_owned(),
                    title: vesper_knowledge::links::trim_kind_prefix(parsed.target.trim())
                        .to_owned(),
                    ..Default::default()
                }
            }
            Err(e) => return Err(map_err("resolve ref", e)),
        };
        links.push(json!({ "ref": raw_ref, "target": target }));
    }
    Ok(json_response(StatusCode::OK, &json!({ "links": links })))
}

async fn search_knowledge(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let text = q.get("q").map(String::as_str).unwrap_or("");
    let kinds = parse_csv_param(q.get("kinds"));
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20);
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let hits =
        vesper_knowledge::wiki::graph::search(&mut conn, user.workspace_id, text, &kinds, limit)
            .await
            .map_err(|e| map_err("search knowledge", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "results": hits })))
}

async fn suggest_knowledge(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let text = q.get("q").map(String::as_str).unwrap_or("");
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let hits = vesper_knowledge::wiki::graph::autocomplete(&mut conn, user.workspace_id, text)
        .await
        .map_err(|e| map_err("suggest knowledge", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "suggestions": hits }),
    ))
}

async fn list_knowledge_pages(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    // Handles GET /api/v1/knowledge/pages.
    let text = |k: &str| q.get(k).cloned().unwrap_or_default();
    let flag = |k: &str| q.get(k).is_some_and(|v| v == "true");
    let int = |k: &str| q.get(k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let query = PageQuery {
        text: text("q"),
        tag: text("tag"),
        folder: text("folder"),
        audience: text("audience"),
        include_agent: flag("include_agent"),
        orphans: flag("orphans"),
        unresolved: flag("unresolved"),
        kind: text("kind"),
        limit: int("limit"),
        offset: int("offset"),
        ..Default::default()
    };
    let table = vesper_knowledge::wiki::pages::query_pages(&mut conn, user.workspace_id, query)
        .await
        .map_err(|e| map_err("list knowledge pages", e))?;
    // The KnowledgePageTable itself ({columns, rows, has_more}), not wrapped.
    Ok(json_response(StatusCode::OK, &table))
}

async fn query_knowledge_pages(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let query: PageQuery = kw::decode_json(body).await?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let table = vesper_knowledge::wiki::pages::query_pages(&mut conn, user.workspace_id, query)
        .await
        .map_err(|e| map_err("query knowledge pages", e))?;
    Ok(json_response(StatusCode::OK, &table))
}

/// Unknown fields are rejected, as `knowledgeJSON` does.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct KnowledgePageInput {
    title: Option<String>,
    path: Option<String>,
    body_md: Option<String>,
    properties: Option<vesper_knowledge::artifacts::Properties>,
    audience: String,
    base_version_id: Option<Uuid>,
    note: String,
    template: String,
}

impl KnowledgePageInput {
    fn save(&self, mode: &str) -> WikiSave {
        let mut body = self.body_md.clone().unwrap_or_default();
        if !self.template.is_empty() {
            let tpl = vesper_knowledge::wiki::capture::template(&self.template).unwrap_or("");
            let props = self.properties.clone().unwrap_or_default();
            body = vesper_knowledge::wiki::capture::render_template(
                tpl,
                self.title.as_deref().unwrap_or(""),
                &Utc::now().format("%Y-%m-%d").to_string(),
                &props,
            );
        }
        WikiSave {
            title: self.title.clone(),
            path: self.path.clone().unwrap_or_default(),
            body,
            properties: self.properties.clone(),
            audience: self.audience.clone(),
            base_id: self.base_version_id,
            note: self.note.clone(),
            mode: mode.to_owned(),
            ..Default::default()
        }
    }
}

/// The page detail, run where `save` ran so the viewer carries over.
async fn page_detail(state: &AppState, ws: Uuid, id: Uuid) -> Result<Response, ApiError> {
    let pool = state.pool.clone();
    let page = kw::run_local(move || async move { kw::knowledge_page(&pool, ws, id).await })
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&page))
}

/// Creates a page, returns its detail.
async fn create_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: KnowledgePageInput = kw::decode_json(body).await?;
    let (ws, uid) = (user.workspace_id, user.id);
    let save = input.save("create");
    let saved = wiki_service(&state)
        .save_as_user(ws, uid, save)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, saved.note.id).await
}

/// The page detail.
async fn get_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = kw::parse_uuid(&id, "id")?;
    page_detail(&state, user.workspace_id, id).await
}

/// Updates a page, returns its detail.
async fn update_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = kw::parse_uuid(&id, "id")?;
    let input: KnowledgePageInput = kw::decode_json(body).await?;
    let (ws, uid) = (user.workspace_id, user.id);
    let save = input.save("");
    let (new_path, body) = (input.path, input.body_md);
    wiki_service(&state)
        .update_as_user(ws, uid, id, save, new_path.as_deref(), body.as_deref())
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, id).await
}

/// `{"deleted": [id]}`.
async fn delete_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = kw::parse_uuid(&id, "id")?;
    let (ws, uid) = (user.workspace_id, user.id);
    kw::run_local({
        let state = state.clone();
        move || async move {
            kw::wiki_service(&state)
                .delete_page_as_user(ws, uid, id)
                .await
        }
    })
    .await
    .map_err(ApiError::from)?;
    Ok(kw::no_store(&json!({ "deleted": [id] })))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ResolveReviewReq {
    decisions: Vec<ReviewDecision>,
}

/// The page detail.
async fn resolve_knowledge_page_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = kw::parse_uuid(&id, "id")?;
    let vid = kw::parse_uuid(&version, "version")?;
    let req: ResolveReviewReq = kw::decode_json(body).await?;
    let (ws, uid) = (user.workspace_id, user.id);
    wiki_service(&state)
        .resolve_changes(ws, uid, page_id, vid, &req.decisions)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, page_id).await
}

/// The page detail.
async fn restore_knowledge_page_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = kw::parse_uuid(&id, "id")?;
    let vid = kw::parse_uuid(&version, "version")?;
    let (ws, uid) = (user.workspace_id, user.id);
    wiki_service(&state)
        .restore_page(ws, uid, page_id, vid)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, page_id).await
}

async fn get_knowledge_page_query(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = kw::parse_uuid(&id, "id")?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let out =
        vesper_knowledge::wiki::pages::saved_page_query(&mut conn, user.workspace_id, page_id)
            .await
            .map_err(|e| map_err("saved page query", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct DailyPageReq {
    date: String,
    folder: String,
    template: String,
}

/// The page detail.
async fn create_daily_page(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let mut req: DailyPageReq = kw::decode_json(body).await?;
    if req.date.is_empty() {
        req.date = Utc::now().format("%Y-%m-%d").to_string();
    }
    let (ws, uid) = (user.workspace_id, user.id);
    let page = wiki_service(&state)
        .daily_page(ws, uid, &req.date, &req.folder, &req.template)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, page.note.id).await
}

fn wiki_safe_title(s: &str) -> String {
    let mapped: String = s
        .chars()
        .map(|c| {
            if "[]#|^/\\".contains(c) || (c as u32) < 32 {
                ' '
            } else {
                c
            }
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A fleeting note in `Inbox/`.
async fn capture_knowledge_note(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: KnowledgePageInput = kw::decode_json(body).await?;
    let mut save = input.save("create");
    let Some(title) = save.title.clone() else {
        return Err(vesper_core::error::AppError::invalid("title", "is required").into());
    };
    let suffix = Uuid::new_v4().to_string();
    save.path = format!("Inbox/{} {}", wiki_safe_title(&title), &suffix[..8]);
    let props = save.properties.get_or_insert_with(Default::default);
    props.insert("type".to_owned(), json!("fleeting"));
    props.insert("zettel_id".to_owned(), json!(Uuid::new_v4().to_string()));
    let (ws, uid) = (user.workspace_id, user.id);
    let saved = kw::run_local({
        let state = state.clone();
        move || async move { kw::wiki_service(&state).save_as_user(ws, uid, save).await }
    })
    .await
    .map_err(ApiError::from)?;
    page_detail(&state, ws, saved.note.id).await
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct FileCaptureReq {
    folder: String,
    merge: Option<Uuid>,
}

/// The filed page's detail.
async fn file_knowledge_capture(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let capture_id = kw::parse_uuid(&id, "id")?;
    let req: FileCaptureReq = kw::decode_json(body).await?;
    let (ws, uid) = (user.workspace_id, user.id);
    let out = wiki_service(&state)
        .file_capture(ws, uid, capture_id, &req.folder, req.merge)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, out.note.id).await
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct FromCanvasReq {
    chat_id: Uuid,
    canvas_id: Uuid,
    folder: String,
}

/// The new page's detail.
async fn create_page_from_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: FromCanvasReq = kw::decode_json(body).await?;
    let (ws, uid) = (user.workspace_id, user.id);
    let out = wiki_service(&state)
        .move_canvas_to_page(ws, uid, req.chat_id, req.canvas_id, &req.folder)
        .await
        .map_err(ApiError::from)?;
    page_detail(&state, ws, out.note.id).await
}

// Knowledge assets, attachments, headings

const KNOWLEDGE_ASSET_LIMIT: usize = 512 << 20;

/// A forbidden attachment is a 403; the rest is an `AppError`.
fn asset_err(e: vesper_knowledge::wiki::assets::AssetError) -> ApiError {
    use vesper_knowledge::wiki::assets::AssetError;
    match e {
        AssetError::AttachmentForbidden => ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            AssetError::AttachmentForbidden.to_string(),
        ),
        AssetError::App(e) => ApiError::from(e),
        other => ApiError::internal("knowledge asset", other),
    }
}

/// The raw body is the file; 201 with its ref.
async fn upload_knowledge_asset(
    State(state): State<AppState>,
    ext: Extensions,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: Body,
) -> Handled {
    use sha2::{Digest, Sha256};
    use vesper_knowledge::wiki::assets::{attachment_folder_path, detect_asset_content_type};
    let user = acting_user(&ext)?;
    let bytes = to_bytes(body, KNOWLEDGE_ASSET_LIMIT).await.map_err(|e| {
        vesper_core::error::AppError::invalid(
            "file",
            format!("could not read attachment (limit 512 MB): {e}"),
        )
    })?;
    if bytes.is_empty() {
        return Err(vesper_core::error::AppError::invalid("file", "is empty").into());
    }
    let mut raw_name = q.get("filename").cloned().unwrap_or_default();
    if raw_name.trim().is_empty() {
        raw_name = headers
            .get("x-filename")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
    }
    let cleaned = raw_name.trim().replace('\\', "/");
    let mut filename = std::path::Path::new(&cleaned)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if matches!(filename.as_str(), "." | ".." | "/" | "") {
        filename = "attachment".to_owned();
    }
    let content_type = detect_asset_content_type(&filename, &bytes[..bytes.len().min(512)]);
    let digest = hex::encode(Sha256::digest(&bytes));
    let wiki = wiki_service(&state);
    let asset = wiki
        .store_knowledge_asset(
            user.workspace_id,
            user.id,
            &digest,
            &filename,
            &content_type,
            bytes.len() as i64,
            std::io::Cursor::new(bytes),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "id": asset.id,
            "ref": vesper_knowledge::wiki::embeds::attachment_ref(asset.id, &asset.filename),
            "url": format!("/api/v1/knowledge/assets/{}", asset.id),
            "filename": asset.filename,
            "path": attachment_folder_path(&asset.filename),
            "content_type": asset.content_type,
            "size_bytes": asset.size_bytes,
        }),
    ))
}

/// The file, with download-safety headers.
async fn get_knowledge_asset(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let (asset, data) = wiki
        .read_knowledge_asset(
            user.workspace_id,
            user.id,
            asset_id,
            KNOWLEDGE_ASSET_LIMIT as i64,
        )
        .await
        .map_err(asset_err)?;
    let disposition =
        if asset.content_type.starts_with("image/") && asset.content_type != "image/svg+xml" {
            "inline"
        } else {
            "attachment"
        };
    let quoted = asset.filename.replace('\\', "\\\\").replace('"', "\\\"");
    let hv = HeaderValue::from_str(&asset.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, hv)], data).into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&format!("{disposition}; filename=\"{quoted}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(resp)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RenameAttachmentReq {
    filename: String,
}

/// The renamed attachment DTO.
async fn rename_knowledge_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = kw::parse_uuid(&id, "id")?;
    let bytes = to_bytes(body, 16 << 10).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid json body",
        )
    })?;
    let req: RenameAttachmentReq = serde_json::from_slice(&bytes).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid json body",
        )
    })?;
    let wiki = wiki_service(&state);
    let asset = wiki
        .rename_knowledge_asset(user.workspace_id, user.id, asset_id, &req.filename)
        .await
        .map_err(asset_err)?;
    let used_in = kw::asset_usages(&state.pool, user.workspace_id, user.id, asset.id).await?;
    Ok(kw::private_no_store_json(&kw::attachment_dto(
        asset.id,
        asset.owner_user_id,
        user.id,
        &asset.filename,
        &asset.content_type,
        asset.size_bytes,
        asset.created_at,
        used_in,
    )))
}

/// `{"deleted": id}`.
async fn delete_knowledge_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let deleted = wiki
        .delete_knowledge_asset(user.workspace_id, user.id, asset_id)
        .await
        .map_err(asset_err)?;
    Ok(kw::private_no_store_json(
        &json!({ "deleted": deleted.id.to_string() }),
    ))
}

// Knowledge bases

async fn list_knowledge_bases(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let wiki = wiki_service(&state);
    let bases = wiki
        .list_bases(user.workspace_id)
        .await
        .map_err(|e| map_err("list bases", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "bases": bases })))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct KnowledgeBasePayload {
    name: String,
    description: String,
    folder: String,
    view_type: String,
    spec: Option<vesper_knowledge::wiki::BaseSpec>,
    raw: String,
}

impl KnowledgeBasePayload {
    /// `raw` wins over `spec`.
    fn into_input(self) -> Result<BaseInput, ApiError> {
        let spec = if !self.raw.trim().is_empty() {
            vesper_knowledge::wiki::parse_base_spec(&self.raw).map_err(ApiError::from)?
        } else {
            self.spec.unwrap_or_default()
        };
        Ok(BaseInput {
            name: self.name,
            description: self.description,
            folder: self.folder,
            view_type: self.view_type,
            spec,
        })
    }
}

/// The base (200).
async fn create_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let payload: KnowledgeBasePayload = kw::decode_json(body).await?;
    let input = payload.into_input()?;
    let wiki = wiki_service(&state);
    let created = wiki
        .create_base(user.workspace_id, Some(user.id), input)
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&created))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct QueryBaseReq {
    spec: Option<vesper_knowledge::wiki::BaseSpec>,
    raw: String,
}

/// `spec` object or `raw` text.
async fn query_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: QueryBaseReq = kw::decode_json(body).await?;
    let spec = if !req.raw.trim().is_empty() {
        vesper_knowledge::wiki::parse_base_spec(&req.raw).map_err(ApiError::from)?
    } else {
        req.spec.unwrap_or_default()
    };
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let out = vesper_knowledge::wiki::evaluate_base(&mut conn, user.workspace_id, spec)
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&out))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct PatchBaseCellsReq {
    updates: Vec<BasePropertyUpdate>,
}

/// `{"updated": n}`.
async fn patch_knowledge_base_cells(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: PatchBaseCellsReq = kw::decode_json(body).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let wiki = wiki_service(&state);
    let out =
        vesper_knowledge::wiki::bulk_update_base_properties_as_user(&wiki, ws, uid, &req.updates)
            .await
            .map_err(ApiError::from)?;
    Ok(kw::no_store(&out))
}

async fn get_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let base = wiki
        .get_base(user.workspace_id, base_id)
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&base))
}

async fn update_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = kw::parse_uuid(&id, "id")?;
    let payload: KnowledgeBasePayload = kw::decode_json(body).await?;
    let input = payload.into_input()?;
    let wiki = wiki_service(&state);
    let updated = wiki
        .update_base(user.workspace_id, base_id, input)
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&updated))
}

/// `{"deleted": true, "id": id}`.
async fn delete_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    wiki.delete_base(user.workspace_id, base_id)
        .await
        .map_err(ApiError::from)?;
    Ok(kw::no_store(&json!({ "deleted": true, "id": base_id })))
}

/// The base evaluated, with its identity.
async fn list_knowledge_base_rows(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let base = wiki
        .get_base(user.workspace_id, base_id)
        .await
        .map_err(ApiError::from)?;
    let mut spec = base.spec.clone();
    if spec.folder.is_empty() && !base.folder.is_empty() {
        spec.folder = base.folder.clone();
    }
    if spec.view.is_empty() {
        spec.view = base.view_type.clone();
    }
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let mut out = vesper_knowledge::wiki::evaluate_base(&mut conn, user.workspace_id, spec)
        .await
        .map_err(ApiError::from)?;
    out.base_id = Some(base.id);
    out.name = base.name;
    out.view_type = base.view_type;
    Ok(kw::no_store(&out))
}

// Knowledge imports

async fn create_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let folder = q.get("folder").map(String::as_str).unwrap_or("");
    let bytes = to_bytes(body, MAX_UPLOAD_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "import archive too large",
        )
    })?;
    let wiki = wiki_service(&state);
    let job = wiki
        .queue_vault(
            user.workspace_id,
            user.id,
            folder,
            std::io::Cursor::new(bytes),
        )
        .await
        .map_err(ApiError::from)?;
    // The job, 202 Accepted.
    Ok(kw::cached(
        StatusCode::ACCEPTED,
        &kw::knowledge_job(&job),
        "no-store",
    ))
}

async fn undo_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let job_id = kw::parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    wiki.undo_vault(user.workspace_id, user.id, job_id)
        .await
        .map_err(ApiError::from)?;
    // Answers with the job as it is now.
    let job = kw::get_import(&state.pool, job_id, user.workspace_id, user.id)
        .await?
        .ok_or(vesper_core::error::AppError::NotFound)?;
    Ok(kw::no_store(&kw::knowledge_job(&job)))
}

// Wiki (OpenAPI)

async fn list_wiki_adrs(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let adrs = vesper_knowledge::wiki::adrs::list_adrs(&mut conn, user.workspace_id)
        .await
        .map_err(|e| map_err("list adrs", e))?;
    let adrs_json: Vec<Value> = adrs.iter().map(adr_json).collect();
    Ok(json_response(StatusCode::OK, &json!({ "adrs": adrs_json })))
}

/// The page at a path (or alias), 404 when there is none.
async fn get_wiki_page_by_path(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let path = vesper_knowledge::links::resolve::normalize_path(
        q.get("path").map(String::as_str).unwrap_or(""),
    );
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let (a, _) = vesper_knowledge::wiki::open_page(&mut conn, user.workspace_id, &path)
        .await
        .map_err(ApiError::from)?;
    drop(conn);
    page_detail(&state, user.workspace_id, a.id).await
}

async fn list_wiki_pages(
    State(state): State<AppState>,
    ext: Extensions,
    q: Query<HashMap<String, String>>,
) -> Handled {
    list_knowledge_pages(State(state), ext, q).await
}

/// Create/save wiki page bodies (the generated API's, which
/// also carry `tags` and `aliases`).
#[derive(Deserialize, Default)]
#[serde(default)]
struct WikiPageBody {
    path: Option<String>,
    title: Option<String>,
    body_md: Option<String>,
    audience: Option<String>,
    properties: Option<vesper_knowledge::artifacts::Properties>,
    tags: Option<Vec<String>>,
    aliases: Option<Vec<String>>,
    base_version_id: Option<Uuid>,
    note: Option<String>,
}

/// Responds 201. A blank body starts with the page's title (a new page from a
/// ghost link).
async fn create_wiki_page(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: WikiPageBody = decode_json(body, MAX_JSON_BODY).await?;
    let mut save = WikiSave {
        path: req.path.clone().unwrap_or_default(),
        audience: req.audience.unwrap_or_default(),
        title: req.title.clone(),
        properties: req.properties,
        tags: req.tags,
        aliases: req.aliases,
        body: req.body_md.unwrap_or_default(),
        mode: "create".to_owned(),
        ..Default::default()
    };
    if save.body.trim().is_empty() {
        let norm = vesper_knowledge::links::resolve::normalize_path(&save.path);
        let title = req
            .title
            .unwrap_or_else(|| vesper_knowledge::links::resolve::title_of(&norm).to_owned());
        save.body = format!("# {title}\n");
    }
    let (ws, uid) = (user.workspace_id, user.id);
    let saved = kw::run_local({
        let state = state.clone();
        move || async move { kw::wiki_service(&state).save_as_user(ws, uid, save).await }
    })
    .await
    .map_err(ApiError::from)?;
    let page = kw::run_local({
        let pool = state.pool.clone();
        let id = saved.note.id;
        move || async move { kw::knowledge_page(&pool, ws, id).await }
    })
    .await
    .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::CREATED, &page))
}

/// Updates by id, 200.
async fn update_wiki_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = kw::parse_uuid(&id, "id")?;
    let req: WikiPageBody = decode_json(body, MAX_JSON_BODY).await?;
    let save = WikiSave {
        audience: req.audience.unwrap_or_default(),
        title: req.title,
        properties: req.properties,
        tags: req.tags,
        aliases: req.aliases,
        base_id: req.base_version_id,
        note: req.note.unwrap_or_default(),
        ..Default::default()
    };
    let (new_path, body_md) = (req.path, req.body_md);
    let (ws, uid) = (user.workspace_id, user.id);
    kw::run_local({
        let state = state.clone();
        move || async move {
            kw::wiki_service(&state)
                .update_as_user(ws, uid, id, save, new_path.as_deref(), body_md.as_deref())
                .await
        }
    })
    .await
    .map_err(ApiError::from)?;
    page_detail(&state, ws, id).await
}

/// `q`, `topic`, repeated `tag`, `limit` (0 lets the
/// service pick its default).
async fn list_wiki_patterns(
    State(state): State<AppState>,
    ext: Extensions,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut text = String::new();
    let mut topic = String::new();
    let mut tags: Vec<String> = Vec::new();
    let mut limit = 0_i64;
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "q" => text = v.into_owned(),
            "topic" => topic = v.into_owned(),
            "tag" => tags.push(v.into_owned()),
            "limit" => limit = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let (text, topic) = (text.as_str(), topic.as_str());
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let patterns = vesper_knowledge::wiki::patterns::browse_patterns(
        &mut conn,
        user.workspace_id,
        text,
        topic,
        &tags,
        limit,
    )
    .await
    .map_err(ApiError::from)?;
    let tags_json: Vec<Value> = patterns
        .1
        .iter()
        .map(|t| json!({ "tag": t.tag, "count": t.count }))
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "patterns": patterns.0, "tags": tags_json }),
    ))
}

async fn list_wiki_suggestions(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let wiki = wiki_service(&state);
    let items = wiki
        .list_proposed(user.workspace_id)
        .await
        .map_err(|e| map_err("list wiki suggestions", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "suggestions": items }),
    ))
}

/// Only `accept` or `reject`; 204 on success.
async fn decide_wiki_suggestion(
    State(state): State<AppState>,
    ext: Extensions,
    Path((version_id, decision)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let vid = kw::parse_uuid(&version_id, "versionId")?;
    if decision != "accept" && decision != "reject" {
        return Err(
            vesper_core::error::AppError::invalid("decision", "must be accept or reject").into(),
        );
    }
    let accept = decision == "accept";
    let ws = user.workspace_id;
    let uid = user.id;
    wiki_service(&state)
        .decide_suggestion(ws, uid, vid, accept)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// 7. Slides & Slide Themes
// ---------------------------------------------------------------------------

/// The deck cut down to its first shown slide and the images
/// that slide uses, with the deck's slide count.
fn deck_cover(body: &str) -> (String, usize) {
    let Ok(mut d) = vesper_knowledge::deck::parse(body) else {
        return (String::new(), 0);
    };
    if d.slides.is_empty() {
        return (String::new(), 0);
    }
    let n = d.slides.len();
    let first = d.slides.iter().position(|s| !s.hidden).unwrap_or(0);
    let first = d.slides.swap_remove(first);
    let mut assets = std::collections::BTreeMap::new();
    for e in &first.elements {
        for x in std::iter::once(e).chain(e.elements.iter()) {
            if let Some(a) = d.assets.get(&x.asset) {
                assets.insert(x.asset.clone(), a.clone());
            }
        }
    }
    d.slides = vec![first];
    d.assets = assets;
    match d.encode() {
        Ok(out) => (out, n),
        Err(_) => (String::new(), n),
    }
}

async fn list_slides(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT cv.id, cv.title, cv.updated_at, c.id AS chat_id, v.body \
         FROM chat_canvases cv \
         JOIN chat_sessions c ON c.id = cv.session_id \
         JOIN LATERAL (SELECT body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true \
         WHERE c.workspace_id = $1 AND c.created_by = $2 AND cv.kind = 'deck' \
         ORDER BY cv.updated_at DESC, cv.id DESC LIMIT 200",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list slides", e))?;
    let decks: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let (cover, n) = deck_cover(&r.get::<String, _>("body"));
            json!({
                "id": r.get::<Uuid, _>("id"),
                "title": r.get::<String, _>("title"),
                "chat_id": r.get::<Uuid, _>("chat_id"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
                "slide_count": n,
                "cover": cover,
            })
        })
        .collect();
    Ok(json_response(StatusCode::OK, &json!({ "decks": decks })))
}

#[derive(Deserialize)]
struct CreateSlidesReq {
    #[serde(default)]
    title: String,
    #[serde(default)]
    theme: String,
    #[serde(default)]
    starter: String,
}

async fn create_slides(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateSlidesReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = slides_service(&state);
    let created = if req.starter.is_empty() {
        svc.create(user.workspace_id, user.id, &req.title, &req.theme)
            .await
    } else {
        svc.create_from_starter(
            user.workspace_id,
            user.id,
            &req.starter,
            &req.title,
            &req.theme,
        )
        .await
    }
    .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &created_canvas_json(&created.0, &created.1),
    ))
}

async fn patch_slides(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    rename_my_canvas(&state, &ext, &canvas_id, body, "deck").await
}

async fn delete_slides(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cv = my_canvas(&state, user, cid, Some("deck")).await?;
    // The deck's chat exists only for it.
    state
        .runs
        .delete_chat(user.workspace_id, user.id, cv.chat_id)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn upload_slide_asset(
    State(state): State<AppState>,
    ext: Extensions,
    canvas_id: Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    upload_design_asset(State(state), ext, canvas_id, headers, body).await
}

async fn get_slide_asset(
    State(state): State<AppState>,
    ext: Extensions,
    path: Path<(String, String)>,
) -> Handled {
    get_design_asset(State(state), ext, path).await
}

// ---------------------------------------------------------------------------
// 8. Sheets
// ---------------------------------------------------------------------------

async fn list_sheets(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = sheets_service(&state);
    let rows = svc
        .list_workbooks(
            user.workspace_id,
            user.id,
            &vesper_knowledge::sheets::ListWorkbooksFilter::default(),
        )
        .await
        .map_err(|e| map_err("list sheets", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "workbooks": rows })))
}

async fn create_sheet(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let created = svc
        .create_workbook(user.workspace_id, user.id, input)
        .await
        .map_err(|e| map_err("create sheet", e))?;
    Ok(json_response(StatusCode::CREATED, &created))
}

async fn get_sheet(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let svc = sheets_service(&state);
    let wb = svc
        .get_workbook(user.workspace_id, user.id, wid)
        .await
        .map_err(|e| map_err("get sheet", e))?;
    Ok(json_response(StatusCode::OK, &wb))
}

async fn patch_sheet(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let input = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let wb = svc
        .update_workbook_meta(user.workspace_id, user.id, wid, input)
        .await
        .map_err(|e| map_err("patch sheet", e))?;
    Ok(json_response(StatusCode::OK, &wb))
}

async fn delete_sheet(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let svc = sheets_service(&state);
    svc.delete_workbook(user.workspace_id, user.id, wid)
        .await
        .map_err(|e| map_err("delete sheet", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn mutate_sheet(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let input = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let out = svc
        .mutate_workbook(user.workspace_id, user.id, wid, input)
        .await
        .map_err(|e| map_err("mutate sheet", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn import_sheet_csv(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let input = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let out = svc
        .import_csv_into_workbook(user.workspace_id, user.id, wid, input)
        .await
        .map_err(|e| map_err("import sheet csv", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn export_sheet_csv(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let sheet_name = q.get("sheet").map(String::as_str).unwrap_or("");
    let svc = sheets_service(&state);
    let (csv, _) = svc
        .export_sheet_csv(user.workspace_id, user.id, wid, sheet_name)
        .await
        .map_err(|e| map_err("export sheet csv", e))?;
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/csv; charset=utf-8"),
        )],
        csv,
    )
        .into_response())
}

async fn list_sheet_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let status = q.get("status").map(String::as_str).unwrap_or("");
    let svc = sheets_service(&state);
    let proposals = svc
        .list_proposals(user.workspace_id, user.id, wid, status)
        .await
        .map_err(|e| map_err("list sheet proposals", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

#[derive(serde::Deserialize)]
struct SheetReview {
    reviewed_version: Option<i32>,
}

async fn apply_sheet_proposal(
    Query(review): Query<SheetReview>,
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, pid)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let proposal_id = parse_uuid(&pid, "pid")?;
    let svc = sheets_service(&state);
    let out = svc
        .apply_proposal(
            user.workspace_id,
            user.id,
            wid,
            proposal_id,
            review.reviewed_version,
        )
        .await
        .map_err(|e| map_err("apply sheet proposal", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn reject_sheet_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, pid)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let proposal_id = parse_uuid(&pid, "pid")?;
    let svc = sheets_service(&state);
    let out = svc
        .reject_proposal(user.workspace_id, user.id, wid, proposal_id)
        .await
        .map_err(|e| map_err("reject sheet proposal", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct EvaluateFormulaReq {
    #[serde(default)]
    sheet: String,
    formula: String,
}

async fn evaluate_sheet_formula(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let req: EvaluateFormulaReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let out = svc
        .evaluate_formula(user.workspace_id, user.id, wid, &req.sheet, &req.formula)
        .await
        .map_err(|e| map_err("evaluate sheet formula", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// 9. Memories & Memory Insights
// ---------------------------------------------------------------------------

fn memory_owner(ws: Uuid, user_id: Uuid, q: &HashMap<String, String>) -> MemoryOwner {
    let persona_id = q.get("persona_id").and_then(|s| Uuid::parse_str(s).ok());
    let space_id = q.get("space_id").and_then(|s| Uuid::parse_str(s).ok());
    let scope = match q.get("scope").map(String::as_str) {
        Some("all") => MemoryScope::All,
        _ => MemoryScope::Own,
    };
    MemoryOwner {
        workspace_id: ws,
        user_id,
        persona_id,
        scope,
        space_id,
    }
}

async fn list_memories(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let query = MemoryQuery {
        text: q.get("q").cloned().unwrap_or_default(),
        r#type: q.get("type").cloned().unwrap_or_default(),
        include_retired: q
            .get("include_retired")
            .map(|s| s == "true")
            .unwrap_or(false),
        by_created: q.get("sort").map(|s| s == "created").unwrap_or(false),
        space: q.get("space_id").and_then(|s| Uuid::parse_str(s).ok()),
        limit: q
            .get("limit")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(100),
        offset: q
            .get("offset")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0),
    };
    let svc = memory_service(&state);
    let entries = svc
        .find(&owner, &query)
        .await
        .map_err(|e| map_err("list memories", e))?;
    let entries_json: Vec<Value> = entries
        .iter()
        .map(|h| json!({ "memory": memory_json(&h.memory), "rank": h.rank }))
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "memories": entries_json }),
    ))
}

#[derive(Deserialize)]
struct CreateMemoryReq {
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(rename = "type", default)]
    r#type: String,
    #[serde(default)]
    persona_id: Option<Uuid>,
    #[serde(default)]
    space_id: Option<Uuid>,
}

async fn create_memory(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateMemoryReq = decode_json(body, MAX_JSON_BODY).await?;
    let owner = MemoryOwner {
        workspace_id: user.workspace_id,
        user_id: user.id,
        persona_id: req.persona_id,
        scope: MemoryScope::Own,
        space_id: req.space_id,
    };
    let input = MemoryInput {
        title: req.title,
        summary: req.summary,
        body: req.body,
        tags: req.tags,
        r#type: req.r#type,
    };
    let src = MemorySource {
        label: "manual".to_owned(),
        chat_id: None,
        run_id: None,
    };
    let svc = memory_service(&state);
    let saved = svc
        .save(&owner, input, &src)
        .await
        .map_err(|e| map_err("create memory", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &memory_save_result_json(&saved),
    ))
}

async fn delete_all_memories(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let svc = memory_service(&state);
    svc.delete_all(&owner)
        .await
        .map_err(|e| map_err("delete all memories", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn export_memories(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let svc = memory_service(&state);
    let entries = svc
        .export(&owner)
        .await
        .map_err(|e| map_err("export memories", e))?;
    let entries_json: Vec<Value> = entries.iter().map(memory_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "memories": entries_json }),
    ))
}

#[derive(Deserialize)]
struct ImportMemoriesReq {
    #[serde(default)]
    memories: Vec<CreateMemoryReq>,
}

async fn import_memories(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: ImportMemoriesReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = memory_service(&state);
    let src = MemorySource {
        label: "import".to_owned(),
        chat_id: None,
        run_id: None,
    };
    let mut imported = 0usize;
    for item in req.memories {
        let owner = MemoryOwner {
            workspace_id: user.workspace_id,
            user_id: user.id,
            persona_id: item.persona_id,
            scope: MemoryScope::Own,
            space_id: item.space_id,
        };
        let input = MemoryInput {
            title: item.title,
            summary: item.summary,
            body: item.body,
            tags: item.tags,
            r#type: item.r#type,
        };
        if svc.save(&owner, input, &src).await.is_ok() {
            imported += 1;
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &json!({ "imported": imported }),
    ))
}

async fn get_memory(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mid = parse_uuid(&id, "id")?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let svc = memory_service(&state);
    let entry = svc
        .get(&owner, mid)
        .await
        .map_err(|e| map_err("get memory", e))?;
    Ok(json_response(StatusCode::OK, &memory_json(&entry)))
}

#[derive(Deserialize)]
struct PatchMemoryReq {
    title: Option<String>,
    summary: Option<String>,
    body: Option<String>,
    tags: Option<Vec<String>>,
    #[serde(rename = "type")]
    r#type: Option<String>,
    #[serde(default)]
    move_entry: bool,
    to_persona: Option<Uuid>,
}

async fn patch_memory(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let mid = parse_uuid(&id, "id")?;
    let req: PatchMemoryReq = decode_json(body, MAX_JSON_BODY).await?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let patch = MemoryPatch {
        title: req.title,
        summary: req.summary,
        body: req.body,
        tags: req.tags,
        r#type: req.r#type,
        move_entry: req.move_entry,
        to_persona: req.to_persona,
    };
    let src = MemorySource {
        label: "manual".to_owned(),
        chat_id: None,
        run_id: None,
    };
    let svc = memory_service(&state);
    let updated = svc
        .update(&owner, mid, patch, &src)
        .await
        .map_err(|e| map_err("patch memory", e))?;
    Ok(json_response(StatusCode::OK, &memory_json(&updated)))
}

async fn delete_memory(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mid = parse_uuid(&id, "id")?;
    let owner = memory_owner(user.workspace_id, user.id, &q);
    let svc = memory_service(&state);
    svc.forget(&owner, mid)
        .await
        .map_err(|e| map_err("delete memory", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn run_memory_insights(State(state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    let svc = memory_service(&state);
    let (_merges, err) = svc.consolidate().await;
    if let Some(e) = err {
        return Err(map_err("consolidate memories", e));
    }
    Ok(json_response(StatusCode::OK, &json!({ "ran": true })))
}

// ---------------------------------------------------------------------------
// 10. Semantic Search
// ---------------------------------------------------------------------------

async fn search_related(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let source_id = parse_uuid(q.get("id").map(String::as_str).unwrap_or(""), "id")?;
    let kind = q.get("kind").cloned().unwrap_or_else(|| "page".to_owned());
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(10);
    let svc = semantic_service(&state);
    let hits = svc
        .related(RelatedQuery {
            workspace_id: user.workspace_id,
            user_id: user.id,
            kind,
            source_id,
            include_agent: false,
            limit,
        })
        .await
        .map_err(|e| map_err("search related", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "results": hits })))
}

async fn search_workspace(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let query = q.get("q").map(String::as_str).unwrap_or("");
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20);
    let svc = semantic_service(&state);
    let pages = svc
        .search_pages(user.workspace_id, Some(user.id), false, None, query, limit)
        .await
        .unwrap_or_default();
    Ok(json_response(StatusCode::OK, &json!({ "results": pages })))
}

async fn reindex_search(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = semantic_service(&state);
    let stats = svc
        .index_workspace(user.workspace_id, 64)
        .await
        .map_err(|e| map_err("reindex search", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "embedded": stats.embedded,
            "skipped": stats.skipped,
            "removed": stats.removed,
        }),
    ))
}

async fn get_search_status(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = semantic_service(&state);
    let status = svc
        .status(user.workspace_id)
        .await
        .map_err(|e| map_err("search status", e))?;
    Ok(json_response(StatusCode::OK, &status))
}

#[derive(Deserialize)]
struct PowerStateReq {
    #[serde(default)]
    throttled: bool,
}

async fn set_search_power_state(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let req: PowerStateReq = decode_json(body, MAX_JSON_BODY).await?;
    let svc = semantic_service(&state);
    svc.set_throttled(req.throttled);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "throttled": svc.is_throttled() }),
    ))
}

// ---------------------------------------------------------------------------
// 11. Home Feed
// ---------------------------------------------------------------------------

async fn get_home_summary(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let lens = q.get("lens").map(String::as_str).unwrap_or("");
    let now = Utc::now();
    let svc = home_service(&state);
    // The server may be remote. Use the viewer's zone for the local day and
    // event times, falling back to a fixed offset or UTC for older clients.
    let summary = if let Some(zone) = q
        .get("timezone")
        .and_then(|s| s.parse::<chrono_tz::Tz>().ok())
    {
        svc.summary(
            user.workspace_id,
            user.id,
            &user.name,
            lens,
            now.with_timezone(&zone),
        )
        .await
    } else {
        let offset = q
            .get("offset_seconds")
            .and_then(|s| s.parse().ok())
            .and_then(FixedOffset::east_opt)
            .unwrap_or_else(|| *now.fixed_offset().offset());
        svc.summary(
            user.workspace_id,
            user.id,
            &user.name,
            lens,
            now.with_timezone(&offset),
        )
        .await
    }
    .map_err(|e| map_err("home summary", e))?;
    Ok(json_response(StatusCode::OK, &summary))
}

async fn list_home_cards(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let lens = q.get("lens").map(String::as_str).unwrap_or("");
    let svc = home_service(&state);
    let cards = svc
        .list_cards(user.workspace_id, user.id, lens)
        .await
        .map_err(|e| map_err("list home cards", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "cards": cards })))
}

async fn post_home_card(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: PostCardInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = home_service(&state);
    let card = svc
        .post_card(user.workspace_id, user.id, input)
        .await
        .map_err(|e| map_err("post home card", e))?;
    Ok(json_response(StatusCode::CREATED, &card))
}

async fn dismiss_home_card(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let card_id = parse_uuid(&id, "id")?;
    let svc = home_service(&state);
    svc.dismiss_card(user.workspace_id, user.id, card_id)
        .await
        .map_err(|e| map_err("dismiss home card", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// 12. Reader & Retention
// ---------------------------------------------------------------------------

async fn list_reader_annotations(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let filter = AnnotationFilter {
        source_kind: q.get("source_kind").cloned().unwrap_or_default(),
        source_id: q.get("source_id").cloned().unwrap_or_default(),
        query: q.get("q").cloned().unwrap_or_default(),
        limit: q
            .get("limit")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(100),
    };
    let svc = retention_service(&state);
    let items = svc
        .annotation_page(
            user.workspace_id,
            user.id,
            &filter,
            q.get("before")
                .map(|s| parse_uuid(s, "before"))
                .transpose()?,
            q.get("id").map(|s| parse_uuid(s, "id")).transpose()?,
        )
        .await
        .map_err(|e| map_err("list annotations", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "annotations": items, "next": if items.len()==filter.limit.clamp(1,200) as usize {items.last().map(|a|a.id)}else{None} }),
    ))
}

async fn create_reader_annotation(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateAnnotationInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = retention_service(&state);
    let created = svc
        .create_annotation(user.workspace_id, user.id, &input)
        .await
        .map_err(|e| map_err("create annotation", e))?;
    Ok(json_response(StatusCode::CREATED, &created))
}

async fn update_reader_annotation(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let aid = parse_uuid(&id, "id")?;
    let input: UpdateAnnotationInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = retention_service(&state);
    let updated = svc
        .update_annotation(user.workspace_id, user.id, aid, &input)
        .await
        .map_err(|e| map_err("update annotation", e))?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn delete_reader_annotation(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let aid = parse_uuid(&id, "id")?;
    let svc = retention_service(&state);
    svc.delete_annotation(user.workspace_id, user.id, aid)
        .await
        .map_err(|e| map_err("delete annotation", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_reader_progress(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let source_kind = q.get("source_kind").map(String::as_str).unwrap_or("");
    let source_id = q.get("source_id").map(String::as_str).unwrap_or("");
    let svc = retention_service(&state);
    let progress = svc
        .get_progress(user.workspace_id, user.id, source_kind, source_id)
        .await
        .map_err(|e| map_err("get progress", e))?;
    Ok(json_response(StatusCode::OK, &progress))
}

async fn put_reader_progress(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: UpsertProgressInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = retention_service(&state);
    let progress = svc
        .upsert_progress(user.workspace_id, user.id, &input)
        .await
        .map_err(|e| map_err("upsert progress", e))?;
    Ok(json_response(StatusCode::OK, &progress))
}

async fn get_reader_article(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let item_id = q.get("item_id").and_then(|s| Uuid::parse_str(s).ok());
    let raw_url = q.get("url").map(String::as_str).unwrap_or("");
    let svc = retention_service(&state);
    let article = svc
        .read_article(user.workspace_id, user.id, item_id, raw_url)
        .await
        .map_err(|e| map_err("read article", e))?;
    Ok(json_response(StatusCode::OK, &article))
}

async fn get_reader_transcript(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let item_id = q.get("item_id").and_then(|s| Uuid::parse_str(s).ok());
    let raw_url = q.get("url").map(String::as_str).unwrap_or("");
    let lang = q.get("lang").map(String::as_str).unwrap_or("");
    let svc = retention_service(&state);
    let transcript = svc
        .read_transcript(user.workspace_id, user.id, item_id, raw_url, lang)
        .await
        .map_err(|e| map_err("read transcript", e))?;
    Ok(json_response(StatusCode::OK, &transcript))
}

async fn list_retention_cards(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let filter = CardFilter {
        deck: q.get("deck").cloned().unwrap_or_default(),
        state: q.get("state").cloned().unwrap_or_default(),
        due_only: q.get("due_only").map(|s| s == "true").unwrap_or(false),
        include_suspended: q
            .get("include_suspended")
            .map(|s| s == "true")
            .unwrap_or(false),
        query: q.get("q").cloned().unwrap_or_default(),
        limit: q
            .get("limit")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(100),
    };
    let svc = retention_service(&state);
    let cards = svc
        .list_cards(user.workspace_id, user.id, &filter)
        .await
        .map_err(|e| map_err("list retention cards", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "cards": cards })))
}

async fn create_retention_cards(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    let svc = retention_service(&state);
    if let Some(arr) = val.get("cards") {
        let inputs: Vec<CreateCardInput> = serde_json::from_value(arr.clone()).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("invalid cards array: {e}"),
            )
        })?;
        let created = svc
            .create_cards_batch(user.workspace_id, user.id, inputs)
            .await
            .map_err(|e| map_err("create cards batch", e))?;
        return Ok(json_response(
            StatusCode::CREATED,
            &json!({ "cards": created }),
        ));
    }
    let input: CreateCardInput = serde_json::from_value(val).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid card body: {e}"),
        )
    })?;
    let created = svc
        .create_card(user.workspace_id, user.id, input)
        .await
        .map_err(|e| map_err("create retention card", e))?;
    Ok(json_response(StatusCode::CREATED, &created))
}

async fn update_retention_card(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&id, "id")?;
    let input: UpdateCardInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = retention_service(&state);
    let updated = svc
        .update_card(user.workspace_id, user.id, cid, &input)
        .await
        .map_err(|e| map_err("update retention card", e))?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn delete_retention_card(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&id, "id")?;
    let svc = retention_service(&state);
    svc.delete_card(user.workspace_id, user.id, cid)
        .await
        .map_err(|e| map_err("delete retention card", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_retention_queue(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let deck = q.get("deck").map(String::as_str).unwrap_or("");
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(20);
    let svc = retention_service(&state);
    let queue = svc
        .get_queue(user.workspace_id, user.id, deck, limit)
        .await
        .map_err(|e| map_err("get retention queue", e))?;
    Ok(json_response(StatusCode::OK, &queue))
}

#[derive(Deserialize)]
struct ReviewCardReq {
    rating: i32,
    #[serde(default)]
    duration_ms: i32,
}

#[derive(Deserialize)]
struct FromAnnotationReq {
    annotation_id: Uuid,
    #[serde(default)]
    front: String,
    #[serde(default)]
    back: String,
    #[serde(default)]
    deck: String,
}

async fn retention_card_action(
    State(state): State<AppState>,
    ext: Extensions,
    Path((first, second)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let svc = retention_service(&state);
    if first == "from-course" {
        let course_id = parse_uuid(&second, "course_id")?;
        let created = svc
            .seed_cards_from_course(user.workspace_id, user.id, course_id)
            .await
            .map_err(|e| map_err("seed cards from course", e))?;
        return Ok(json_response(
            StatusCode::CREATED,
            &json!({ "cards": created }),
        ));
    }
    if first == "from-annotation" {
        let req: FromAnnotationReq = decode_json(body, MAX_JSON_BODY).await?;
        let created = svc
            .create_card_from_annotation(
                user.workspace_id,
                user.id,
                req.annotation_id,
                &req.front,
                &req.back,
                &req.deck,
            )
            .await
            .map_err(|e| map_err("card from annotation", e))?;
        return Ok(json_response(StatusCode::CREATED, &created));
    }
    if second == "review" {
        let card_id = parse_uuid(&first, "id")?;
        let req: ReviewCardReq = decode_json(body, MAX_JSON_BODY).await?;
        let rating = match req.rating {
            1 => Rating::Again,
            2 => Rating::Hard,
            3 => Rating::Good,
            4 => Rating::Easy,
            _ => {
                return Err(ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "rating must be 1..=4",
                    "rating",
                ));
            }
        };
        let out = svc
            .review_card(user.workspace_id, user.id, card_id, rating, req.duration_ms)
            .await
            .map_err(|e| map_err("review card", e))?;
        return Ok(json_response(StatusCode::OK, &out));
    }
    Err(ApiError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "unknown retention card action",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn router_builds_without_panicking() {
        let _r = router();
    }

    #[test]
    fn openapi_routes_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for &(method, path) in OPENAPI_ROUTES {
            assert!(
                matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE"),
                "unexpected HTTP method {method} for {path}"
            );
            assert!(
                path.starts_with('/'),
                "OpenAPI route path must start with '/': {path}"
            );
            assert!(
                seen.insert((method, path)),
                "duplicate OpenAPI route: {method} {path}"
            );
            // Must not duplicate routes owned by library_spaces.rs or dev_workbench.rs.
            assert_ne!(
                (method, path),
                ("GET", "/canvases"),
                "GET /canvases is owned by library_spaces.rs"
            );
            assert!(
                !path.starts_with("/knowledge/folder-syncs"),
                "folder-syncs routes are owned by dev_workbench.rs: {path}"
            );
        }
        assert!(OPENAPI_ROUTES.len() >= 80);
    }
}
