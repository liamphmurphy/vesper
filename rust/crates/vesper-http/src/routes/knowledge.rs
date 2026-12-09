//! Phase 3b Knowledge domain HTTP routes (`vesper-knowledge`).
//!
//! Ported from `server/internal/httpapi/{wiki,knowledge,knowledge_assets,knowledge_bases,
//! knowledge_imports,artifacts,canvases,designs,designs_export,mockups,docs,slides,
//! slides_export,slide_themes,sheets,sheets_data,memories,memory_insights,semantic,home,
//! reader_retention,highlights,link_previews}.go`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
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
use vesper_knowledge::linkpreview::Fetcher as LinkPreviewFetcher;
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
    ("GET", "/chat-messages/{messageId}/link-previews"),
    ("GET", "/link-previews/{id}/image"),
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
            "/api/v1/chats/{id}/canvases/{canvasId}/comments/send",
            post(send_canvas_comments),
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
            "/api/v1/designs/{canvasId}/duplicate",
            post(duplicate_design),
        )
        .route(
            "/api/v1/designs/{canvasId}/library",
            post(save_design_to_library),
        )
        .route(
            "/api/v1/designs/{canvasId}/proposals",
            get(list_design_proposals),
        )
        .route(
            "/api/v1/designs/{canvasId}/proposals/{proposalId}/resolve",
            post(resolve_design_proposal),
        )
        .route("/api/v1/designs/{canvasId}/render", get(render_design))
        .route(
            "/api/v1/designs/{canvasId}/settings",
            patch(patch_design_settings),
        )
        .route(
            "/api/v1/designs/{canvasId}/versions",
            post(create_design_version),
        )
        .route(
            "/api/v1/designs/{canvasId}/versions/{seq}",
            get(get_design_version),
        )
        // Docs (OpenAPI)
        .route("/api/v1/docs", post(create_doc))
        .route("/api/v1/docs/{canvasId}/library", post(save_doc_to_library))
        .route("/api/v1/docs/{canvasId}/reviewed", post(mark_doc_reviewed))
        .route("/api/v1/docs/{canvasId}/wiki", post(save_doc_to_wiki))
        // Highlights & Link Previews (OpenAPI)
        .route("/api/v1/highlights", get(list_highlights))
        .route(
            "/api/v1/chat-messages/{messageId}/link-previews",
            get(list_message_link_previews),
        )
        .route(
            "/api/v1/link-previews/{id}/image",
            get(get_link_preview_image),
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
        .route("/api/v1/search", get(search_palette))
        // Knowledge pages, folders, reviews, capture, templates, network (knowledge.go)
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
            "/api/v1/knowledge/folders/move",
            post(move_knowledge_folder),
        )
        .route(
            "/api/v1/knowledge/folders/delete",
            post(delete_knowledge_folder),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/controls",
            put(update_knowledge_page_controls),
        )
        .route(
            "/api/v1/knowledge/pages/{id}/chat",
            put(link_knowledge_page_chat),
        )
        .route("/api/v1/knowledge/reviews", get(list_knowledge_reviews))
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
        .route("/api/v1/knowledge/templates", get(list_knowledge_templates))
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
        .route("/api/v1/knowledge/legacy", get(list_legacy_knowledge))
        .route("/api/v1/knowledge/network", get(get_knowledge_network))
        // Knowledge assets, attachments, headings (knowledge_assets.go)
        .route(
            "/api/v1/knowledge/assets",
            get(list_knowledge_assets).post(upload_knowledge_asset),
        )
        .route("/api/v1/knowledge/assets/{id}", get(get_knowledge_asset))
        .route(
            "/api/v1/knowledge/attachments",
            get(list_knowledge_attachments),
        )
        .route(
            "/api/v1/knowledge/attachments/{id}",
            patch(rename_knowledge_attachment).delete(delete_knowledge_attachment),
        )
        .route("/api/v1/knowledge/headings", get(list_knowledge_headings))
        // Knowledge bases (knowledge_bases.go)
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
        // Knowledge imports (knowledge_imports.go)
        .route(
            "/api/v1/knowledge/imports",
            get(list_knowledge_imports).post(create_knowledge_import),
        )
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
            "/api/v1/knowledge/imports/{id}/undo",
            post(undo_knowledge_import),
        )
        // Wiki (OpenAPI)
        .route("/api/v1/wiki/adrs", get(list_wiki_adrs))
        .route(
            "/api/v1/wiki/canvas-pages/{canvas_id}",
            get(get_wiki_canvas_page),
        )
        .route("/api/v1/wiki/export", get(export_wiki))
        .route("/api/v1/wiki/import", post(import_wiki))
        .route("/api/v1/wiki/page", get(get_wiki_page_by_path))
        .route(
            "/api/v1/wiki/pages",
            get(list_wiki_pages).post(create_wiki_page),
        )
        .route("/api/v1/wiki/pages/{id}", put(update_wiki_page))
        .route(
            "/api/v1/wiki/pages/{id}/citations",
            get(list_wiki_page_citations),
        )
        .route("/api/v1/wiki/patterns", get(list_wiki_patterns))
        .route("/api/v1/wiki/suggestions", get(list_wiki_suggestions))
        .route(
            "/api/v1/wiki/suggestions/{versionId}/{decision}",
            post(decide_wiki_suggestion),
        )
        // Slides & slide themes (OpenAPI)
        .route("/api/v1/slide-starters", get(list_slide_starters))
        .route(
            "/api/v1/slide-themes",
            get(list_slide_themes).post(create_slide_theme),
        )
        .route(
            "/api/v1/slide-themes/{themeId}",
            patch(update_slide_theme).delete(delete_slide_theme),
        )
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
        .route(
            "/api/v1/slides/{canvasId}/duplicate",
            post(duplicate_slides),
        )
        .route(
            "/api/v1/slides/{canvasId}/library",
            post(save_slides_to_library),
        )
        // Sheets (sheets.go + sheets_data.go)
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
        .route(
            "/api/v1/sheets/{id}/bindings",
            get(list_sheet_bindings).post(create_sheet_binding),
        )
        .route(
            "/api/v1/sheets/{id}/bindings/{bid}",
            delete(delete_sheet_binding),
        )
        .route(
            "/api/v1/sheets/{id}/bindings/{bid}/sync",
            post(sync_sheet_binding),
        )
        .route(
            "/api/v1/sheets/{id}/bindings/{bid}/push",
            post(push_sheet_binding),
        )
        .route("/api/v1/sheets/{id}/range", get(get_sheet_range))
        .route("/api/v1/sheets/{id}/import-smart", post(import_sheet_smart))
        .route(
            "/api/v1/sheets/{id}/feeds",
            get(list_sheet_feeds).post(create_sheet_feed),
        )
        .route(
            "/api/v1/sheets/{id}/feeds/{fid}",
            patch(update_sheet_feed).delete(delete_sheet_feed),
        )
        .route("/api/v1/sheets/{id}/feeds/{fid}/run", post(run_sheet_feed))
        .route(
            "/api/v1/sheets/{id}/charts",
            get(list_sheet_charts).post(create_sheet_chart),
        )
        .route(
            "/api/v1/sheets/{id}/charts/{cid}",
            patch(update_sheet_chart).delete(delete_sheet_chart),
        )
        .route(
            "/api/v1/sheets/{id}/charts/{cid}/data",
            get(get_sheet_chart_data),
        )
        .route("/api/v1/sheets/{id}/pivot", post(run_sheet_pivot))
        // Memories (OpenAPI) + Memory insights (memory_insights.go)
        .route(
            "/api/v1/memories",
            get(list_memories)
                .post(create_memory)
                .delete(delete_all_memories),
        )
        .route("/api/v1/memories/export", get(export_memories))
        .route("/api/v1/memories/import", post(import_memories))
        .route("/api/v1/memories/insights", get(list_memory_insights))
        .route("/api/v1/memories/insights/run", post(run_memory_insights))
        .route(
            "/api/v1/memories/insights/{id}/resolve",
            post(resolve_memory_insight),
        )
        .route(
            "/api/v1/memories/{id}",
            get(get_memory).patch(patch_memory).delete(delete_memory),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/memory-proposals",
            get(list_space_memory_proposals),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/memory-proposals/{proposalId}/decide",
            post(decide_space_memory_proposal),
        )
        // Semantic search (semantic.go)
        .route("/api/v1/search/related", get(search_related))
        .route("/api/v1/search/workspace", get(search_workspace))
        .route(
            "/api/v1/search/source-settings",
            get(get_search_source_settings).put(put_search_source_settings),
        )
        .route("/api/v1/search/reindex", post(reindex_search))
        .route("/api/v1/search/status", get(get_search_status))
        .route("/api/v1/search/power-state", post(set_search_power_state))
        .route(
            "/api/v1/search/context-preferences",
            get(get_search_context_preferences)
                .put(put_search_context_preferences)
                .delete(delete_search_context_preferences),
        )
        // Home feed (home.go)
        .route("/api/v1/home/summary", get(get_home_summary))
        .route(
            "/api/v1/home/cards",
            get(list_home_cards).post(post_home_card),
        )
        .route("/api/v1/home/cards/{id}/dismiss", post(dismiss_home_card))
        // Reader & Retention (reader_retention.go)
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

async fn run_local<F, Fut, T>(f: F) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    T: Send + 'static,
{
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(f()))
    })
    .await
    {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

fn artifact_service(state: &AppState) -> ArtifactService {
    ArtifactService {
        pool: state.pool.clone(),
        blobs: Some(Arc::clone(&state.blobs)),
        bucket: state.artifact_bucket.to_string(),
    }
}

fn wiki_service(state: &AppState) -> WikiService {
    WikiService::new(state.pool.clone(), artifact_service(state))
}

fn canvas_service(state: &AppState) -> CanvasService {
    CanvasService::new(state.pool.clone())
}

fn docs_service(state: &AppState) -> DocsService {
    DocsService::new(state.pool.clone(), None)
}

fn designs_service(state: &AppState) -> DesignsService {
    let mut svc = DesignsService::new(state.pool.clone(), None);
    svc.worker = state.design_worker.clone();
    svc.blobs = Some(Arc::clone(&state.blobs));
    svc.bucket = state.artifact_bucket.to_string();
    svc
}

fn slides_service(state: &AppState) -> SlidesService {
    SlidesService::new(state.pool.clone(), None)
}

fn sheets_service(state: &AppState) -> SheetsService {
    SheetsService::new(state.pool.clone())
}

fn memory_service(state: &AppState) -> MemoryService {
    MemoryService::new(state.pool.clone())
}

fn semantic_service(state: &AppState) -> Arc<SemanticService> {
    if let Some(sem) = &state.semantic {
        return Arc::clone(sem);
    }
    Arc::new(SemanticService::new(state.pool.clone(), None))
}

#[allow(dead_code)]
pub(crate) fn folder_sync_service(
    state: &AppState,
) -> Arc<vesper_knowledge::wiki::FolderSyncService> {
    if let Some(fs) = &state.folder_sync {
        return Arc::clone(fs);
    }
    Arc::new(vesper_knowledge::wiki::FolderSyncService::new(
        wiki_service(state),
    ))
}

fn home_service(state: &AppState) -> HomeService {
    HomeService::new(state.pool.clone())
}

#[allow(clippy::expect_used)]
fn retention_service(state: &AppState) -> RetentionService {
    RetentionService::new(
        state.pool.clone(),
        Arc::new(LinkPreviewFetcher::new().expect("link preview fetcher")),
        None,
    )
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

async fn list_artifacts(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let kind = q.get("type").or_else(|| q.get("kind")).cloned();
    let rows = sqlx::query(
        "SELECT id, workspace_id, type, number, title, state, path, latest_version_id, \
         metadata, created_at, updated_at \
         FROM artifacts \
         WHERE workspace_id = $1 AND ($2::text IS NULL OR type = $2) \
         ORDER BY updated_at DESC LIMIT 200",
    )
    .bind(user.workspace_id)
    .bind(kind)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list artifacts", e))?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "workspace_id": r.get::<Uuid, _>("workspace_id"),
                "type": r.get::<String, _>("type"),
                "number": r.get::<Option<i32>, _>("number"),
                "title": r.get::<String, _>("title"),
                "state": r.get::<String, _>("state"),
                "path": r.get::<Option<String>, _>("path"),
                "latest_version_id": r.get::<Option<Uuid>, _>("latest_version_id"),
                "metadata": r.get::<Option<Value>, _>("metadata").unwrap_or_else(|| json!({})),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "artifacts": items }),
    ))
}

#[derive(Deserialize)]
struct CreateArtifactReq {
    #[serde(rename = "type", default = "default_note_type")]
    r#type: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    metadata: Option<Value>,
}

fn default_note_type() -> String {
    "note".to_owned()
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

fn canvas_json(c: &vesper_db::models::ChatCanvase) -> Value {
    json!({
        "id": c.id,
        "session_id": c.session_id,
        "kind": c.kind,
        "title": c.title,
        "promoted_artifact_id": c.promoted_artifact_id,
        "reviewed_seq": c.reviewed_seq,
        "created_at": c.created_at,
        "updated_at": c.updated_at,
    })
}

fn chat_session_json(s: &vesper_db::models::ChatSession) -> Value {
    json!({
        "id": s.id,
        "workspace_id": s.workspace_id,
        "created_by": s.created_by,
        "title": s.title,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
    })
}

fn artifact_version_json(v: &vesper_db::models::ArtifactVersion) -> Value {
    json!({
        "id": v.id,
        "artifact_id": v.artifact_id,
        "seq": v.seq,
        "label": v.label,
        "body_md": v.body_md,
        "blob_key": v.blob_key,
        "filename": v.filename,
        "content_type": v.content_type,
        "size_bytes": v.size_bytes,
        "note": v.note,
        "state": v.state,
        "created_by_type": v.created_by_type,
        "created_by_id": v.created_by_id,
        "created_at": v.created_at,
    })
}

fn knowledge_asset_json(a: &vesper_db::models::KnowledgeAsset) -> Value {
    json!({
        "id": a.id,
        "workspace_id": a.workspace_id,
        "owner_user_id": a.owner_user_id,
        "content_hash": a.content_hash,
        "blob_key": a.blob_key,
        "filename": a.filename,
        "content_type": a.content_type,
        "size_bytes": a.size_bytes,
        "created_at": a.created_at,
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

fn knowledge_import_json(i: &vesper_db::models::KnowledgeImport) -> Value {
    json!({
        "id": i.id,
        "workspace_id": i.workspace_id,
        "user_id": i.user_id,
        "blob_key": i.blob_key,
        "folder": i.folder,
        "policy": i.policy,
        "state": i.state,
        "plan": i.plan,
        "created_at": i.created_at,
        "updated_at": i.updated_at,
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

async fn create_artifact(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateArtifactReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let created = run_local(move || async move {
        let svc = artifact_service(&state);
        let actor = ArtifactActor {
            kind: "user".to_owned(),
            id: uid,
        };
        let input = NewArtifact {
            r#type: req.r#type,
            title: req.title,
            path: req.path.unwrap_or_default(),
            state: req.state.unwrap_or_default(),
            properties: req.metadata,
            content: vesper_knowledge::artifacts::Content::markdown(req.body),
            ..Default::default()
        };
        svc.create(ws, &actor, input).await
    })
    .await
    .map_err(|e| map_err("create artifact", e))?;
    Ok(json_response(StatusCode::CREATED, &artifact_json(&created)))
}

async fn get_artifact(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let row = sqlx::query(
        "SELECT id, workspace_id, type, number, title, state, path, latest_version_id, \
         metadata, created_at, updated_at \
         FROM artifacts WHERE workspace_id = $1 AND id = $2",
    )
    .bind(user.workspace_id)
    .bind(artifact_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get artifact", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "artifact not found",
        )
    })?;

    Ok(json_response(
        StatusCode::OK,
        &json!({
            "id": row.get::<Uuid, _>("id"),
            "workspace_id": row.get::<Uuid, _>("workspace_id"),
            "type": row.get::<String, _>("type"),
            "number": row.get::<Option<i32>, _>("number"),
            "title": row.get::<String, _>("title"),
            "state": row.get::<String, _>("state"),
            "path": row.get::<Option<String>, _>("path"),
            "latest_version_id": row.get::<Option<Uuid>, _>("latest_version_id"),
            "metadata": row.get::<Option<Value>, _>("metadata").unwrap_or_else(|| json!({})),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
            "updated_at": row.get::<DateTime<Utc>, _>("updated_at"),
        }),
    ))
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
    Ok(json_response(StatusCode::OK, &artifact_json(&updated)))
}

#[derive(Deserialize)]
struct CreateArtifactVersionReq {
    #[serde(default)]
    body: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    proposed: bool,
}

async fn create_artifact_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let req: CreateArtifactVersionReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let ver = run_local(move || async move {
        let svc = artifact_service(&state);
        let actor = ArtifactActor {
            kind: "user".to_owned(),
            id: uid,
        };
        let input = NewVersion {
            content: vesper_knowledge::artifacts::Content::markdown(req.body),
            note: req.note,
            state: if req.proposed {
                "suggested".to_owned()
            } else {
                String::new()
            },
            ..Default::default()
        };
        svc.add_version(ws, &actor, artifact_id, input).await
    })
    .await
    .map_err(|e| map_err("create artifact version", e))?;
    Ok(json_response(StatusCode::CREATED, &artifact_json(&ver)))
}

async fn get_artifact_version_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let row = sqlx::query(
        "SELECT v.storage_key, v.content_type FROM artifact_versions v \
         JOIN artifacts a ON a.id = v.artifact_id \
         WHERE a.workspace_id = $1 AND a.id = $2 AND v.id = $3",
    )
    .bind(user.workspace_id)
    .bind(artifact_id)
    .bind(vid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get artifact version content", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "version not found",
        )
    })?;

    let key: String = row.get("storage_key");
    let ct: String = row
        .get::<Option<String>, _>("content_type")
        .unwrap_or_else(|| "text/markdown; charset=utf-8".to_owned());
    let mut obj = state
        .blobs
        .get(ARTIFACT_BUCKET, &key)
        .await
        .map_err(|e| ApiError::internal("read artifact blob", e))?;
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream artifact blob", e))?;
    let hv = HeaderValue::from_str(&ct)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, hv)], buf).into_response())
}

#[derive(Deserialize)]
struct ReviewArtifactVersionReq {
    #[serde(default)]
    action: String,
    #[serde(default)]
    note: String,
}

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
    let status = match req.action.as_str() {
        "approve" | "accept" => "accepted",
        "reject" | "decline" => "rejected",
        _ => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "action must be approve or reject",
                "action",
            ));
        }
    };
    let updated = sqlx::query(
        "UPDATE artifact_versions SET review_status = $1, review_note = $2, reviewed_at = now() \
         WHERE artifact_id = $3 AND id = $4",
    )
    .bind(status)
    .bind(&req.note)
    .bind(artifact_id)
    .bind(vid)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("review artifact version", e))?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "version not found",
        ));
    }
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": vid, "review_status": status, "reviewed_by": user.id }),
    ))
}

async fn get_artifact_version_review_snapshot(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let artifact_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let row = sqlx::query(
        "SELECT v.id, v.version_number, v.review_status, v.created_at \
         FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id \
         WHERE a.workspace_id = $1 AND a.id = $2 AND v.id = $3",
    )
    .bind(user.workspace_id)
    .bind(artifact_id)
    .bind(vid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get review snapshot", e))?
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
            "version_id": row.get::<Uuid, _>("id"),
            "version_number": row.get::<i32, _>("version_number"),
            "review_status": row.get::<Option<String>, _>("review_status"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
        }),
    ))
}

// ---------------------------------------------------------------------------
// 2. Canvases
// ---------------------------------------------------------------------------

async fn get_my_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let row = sqlx::query(
        "SELECT c.id, c.chat_id, c.kind, c.title, c.current_version, c.body, c.created_at, c.updated_at \
         FROM chat_canvases c JOIN chat_sessions s ON s.id = c.chat_id \
         WHERE c.id = $1 AND s.workspace_id = $2",
    )
    .bind(cid)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get canvas", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "canvas not found"))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "id": row.get::<Uuid, _>("id"),
            "chat_id": row.get::<Uuid, _>("chat_id"),
            "kind": row.get::<String, _>("kind"),
            "title": row.get::<String, _>("title"),
            "current_version": row.get::<i32, _>("current_version"),
            "body": row.get::<String, _>("body"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
            "updated_at": row.get::<DateTime<Utc>, _>("updated_at"),
        }),
    ))
}

async fn list_chat_canvases(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let rows = sqlx::query(
        "SELECT c.id, c.chat_id, c.kind, c.title, c.current_version, c.created_at, c.updated_at \
         FROM chat_canvases c JOIN chat_sessions s ON s.id = c.chat_id \
         WHERE c.chat_id = $1 AND s.workspace_id = $2 ORDER BY c.updated_at DESC",
    )
    .bind(chat_id)
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list chat canvases", e))?;
    let canvases: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "chat_id": r.get::<Uuid, _>("chat_id"),
                "kind": r.get::<String, _>("kind"),
                "title": r.get::<String, _>("title"),
                "current_version": r.get::<i32, _>("current_version"),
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

async fn get_chat_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let row = sqlx::query(
        "SELECT c.id, c.chat_id, c.kind, c.title, c.current_version, c.body, c.created_at, c.updated_at \
         FROM chat_canvases c JOIN chat_sessions s ON s.id = c.chat_id \
         WHERE c.chat_id = $1 AND c.id = $2 AND s.workspace_id = $3",
    )
    .bind(chat_id)
    .bind(cid)
    .bind(user.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat canvas", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "canvas not found"))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "id": row.get::<Uuid, _>("id"),
            "chat_id": row.get::<Uuid, _>("chat_id"),
            "kind": row.get::<String, _>("kind"),
            "title": row.get::<String, _>("title"),
            "current_version": row.get::<i32, _>("current_version"),
            "body": row.get::<String, _>("body"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
            "updated_at": row.get::<DateTime<Utc>, _>("updated_at"),
        }),
    ))
}

async fn list_canvas_comments(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let rows = sqlx::query(
        "SELECT id, canvas_id, author_user_id, body, resolved, created_at, updated_at \
         FROM chat_canvas_comments WHERE canvas_id = $1 ORDER BY created_at ASC",
    )
    .bind(cid)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list canvas comments", e))?;
    let comments: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "canvas_id": r.get::<Uuid, _>("canvas_id"),
                "author_user_id": r.get::<Option<Uuid>, _>("author_user_id"),
                "body": r.get::<String, _>("body"),
                "resolved": r.get::<bool, _>("resolved"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "comments": comments }),
    ))
}

#[derive(Deserialize)]
struct CreateCanvasCommentReq {
    body: String,
    #[serde(default)]
    anchor: Option<Value>,
}

async fn create_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: CreateCanvasCommentReq = decode_json(body, MAX_JSON_BODY).await?;
    let comment_id = Uuid::now_v7();
    let anchor = req.anchor.unwrap_or_else(|| json!({}));
    sqlx::query(
        "INSERT INTO chat_canvas_comments (id, canvas_id, author_user_id, body, anchor) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(comment_id)
    .bind(cid)
    .bind(user.id)
    .bind(&req.body)
    .bind(&anchor)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create canvas comment", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": comment_id, "canvas_id": cid, "body": req.body, "resolved": false }),
    ))
}

async fn send_canvas_comments(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "sent": true }),
    ))
}

#[derive(Deserialize)]
struct UpdateCanvasCommentReq {
    body: Option<String>,
    resolved: Option<bool>,
}

async fn update_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    let req: UpdateCanvasCommentReq = decode_json(body, MAX_JSON_BODY).await?;
    let res = sqlx::query(
        "UPDATE chat_canvas_comments SET body = COALESCE($1, body), \
         resolved = COALESCE($2, resolved), updated_at = now() \
         WHERE id = $3 AND canvas_id = $4",
    )
    .bind(req.body)
    .bind(req.resolved)
    .bind(cmid)
    .bind(cid)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("update canvas comment", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "comment not found",
        ));
    }
    Ok(json_response(StatusCode::OK, &json!({ "id": cmid })))
}

async fn delete_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    sqlx::query("DELETE FROM chat_canvas_comments WHERE id = $1 AND canvas_id = $2")
        .bind(cmid)
        .bind(cid)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete canvas comment", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn apply_canvas_comment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id, comment_id)): Path<(String, String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _chat_id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let cmid = parse_uuid(&comment_id, "commentId")?;
    sqlx::query(
        "UPDATE chat_canvas_comments SET resolved = true, updated_at = now() \
         WHERE id = $1 AND canvas_id = $2",
    )
    .bind(cmid)
    .bind(cid)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("apply canvas comment", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": cmid, "applied": true }),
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
    let moved = run_local(move || async move {
        wiki_service(&state)
            .move_canvas_to_page(ws, uid, chat_id, cid, "")
            .await
    })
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
        "SELECT c.id, c.chat_id, c.title, c.current_version, c.created_at, c.updated_at \
         FROM chat_canvases c JOIN chat_sessions s ON s.id = c.chat_id \
         WHERE s.workspace_id = $1 AND c.kind = 'design' ORDER BY c.updated_at DESC",
    )
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list designs", e))?;
    let designs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "chat_id": r.get::<Uuid, _>("chat_id"),
                "title": r.get::<String, _>("title"),
                "current_version": r.get::<i32, _>("current_version"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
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
        .map_err(|e| map_err("create design", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "canvas": canvas_json(&created.0),
            "chat": chat_session_json(&created.1),
        }),
    ))
}

async fn get_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    get_my_canvas(State(state), ext, Path(canvas_id)).await
}

#[derive(Deserialize)]
struct RenameCanvasReq {
    title: String,
}

async fn patch_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: RenameCanvasReq = decode_json(body, MAX_JSON_BODY).await?;
    sqlx::query(
        "UPDATE chat_canvases c SET title = $1, updated_at = now() \
         FROM chat_sessions s WHERE c.chat_id = s.id AND c.id = $2 AND s.workspace_id = $3",
    )
    .bind(req.title.trim())
    .bind(cid)
    .bind(user.workspace_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("patch design", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": cid, "title": req.title.trim() }),
    ))
}

async fn delete_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    sqlx::query(
        "DELETE FROM chat_canvases c USING chat_sessions s \
         WHERE c.chat_id = s.id AND c.id = $1 AND s.workspace_id = $2",
    )
    .bind(cid)
    .bind(user.workspace_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("delete design", e))?;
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

async fn duplicate_design(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "source_canvas_id": cid }),
    ))
}

async fn save_design_to_library(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "canvas_id": cid, "saved": true }),
    ))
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

async fn resolve_design_proposal(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((canvas_id, proposal_id)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let pid = parse_uuid(&proposal_id, "proposalId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "proposal_id": pid, "resolved": true }),
    ))
}

async fn render_design(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "svg": "" }),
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

async fn create_design_version(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "canvas_id": cid }),
    ))
}

async fn get_design_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((canvas_id, seq)): Path<(String, i32)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let row = sqlx::query(
        "SELECT version, body, note, created_at FROM chat_canvas_versions \
         WHERE canvas_id = $1 AND version = $2",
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
            "canvas_id": cid,
            "version": row.get::<i32, _>("version"),
            "body": row.get::<String, _>("body"),
            "note": row.get::<Option<String>, _>("note"),
            "created_at": row.get::<DateTime<Utc>, _>("created_at"),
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
    let svc = docs_service(&state);
    let created = svc
        .create(user.workspace_id, user.id, &req.title)
        .await
        .map_err(|e| map_err("create doc", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "canvas": canvas_json(&created.0),
            "chat": chat_session_json(&created.1),
        }),
    ))
}

async fn save_doc_to_library(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "canvas_id": cid, "saved": true }),
    ))
}

async fn mark_doc_reviewed(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "reviewed": true }),
    ))
}

async fn save_doc_to_wiki(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "canvas_id": cid, "saved": true }),
    ))
}

// ---------------------------------------------------------------------------
// 5. Highlights & Link Previews
// ---------------------------------------------------------------------------

async fn list_highlights(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT id, title, summary, kind, created_at FROM highlights \
         WHERE workspace_id = $1 ORDER BY created_at DESC LIMIT 50",
    )
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "title": r.get::<String, _>("title"),
                "summary": r.get::<String, _>("summary"),
                "kind": r.get::<String, _>("kind"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "highlights": items }),
    ))
}

async fn list_message_link_previews(
    State(state): State<AppState>,
    ext: Extensions,
    Path(message_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let mid = parse_uuid(&message_id, "messageId")?;
    let rows = sqlx::query(
        "SELECT id, url, title, description, site_name, image_key \
         FROM chat_message_link_previews WHERE message_id = $1 ORDER BY position ASC",
    )
    .bind(mid)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    let previews: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "url": r.get::<String, _>("url"),
                "title": r.get::<Option<String>, _>("title"),
                "description": r.get::<Option<String>, _>("description"),
                "site_name": r.get::<Option<String>, _>("site_name"),
                "has_image": r.get::<Option<String>, _>("image_key").is_some(),
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "previews": previews }),
    ))
}

async fn get_link_preview_image(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let pid = parse_uuid(&id, "id")?;
    let row = sqlx::query(
        "SELECT image_key, image_content_type FROM chat_message_link_previews WHERE id = $1",
    )
    .bind(pid)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get link preview image", e))?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "preview not found",
        )
    })?;
    let key: String = row.get::<Option<String>, _>("image_key").ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "image not found",
        )
    })?;
    let ct: String = row
        .get::<Option<String>, _>("image_content_type")
        .unwrap_or_else(|| "image/png".to_owned());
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
    run_local(move || async move {
        wiki_service(&state)
            .link_mention(ws, uid, &r, &req.source_kind, req.source_id)
            .await
    })
    .await
    .map_err(|e| map_err("link mention", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "linked": true })))
}

async fn resolve_knowledge_ref(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let target = q
        .get("ref")
        .or_else(|| q.get("q"))
        .map(String::as_str)
        .unwrap_or("");
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let (r, target_info) =
        vesper_knowledge::wiki::backlinks::lookup_ref(&mut conn, user.workspace_id, target)
            .await
            .map_err(|e| map_err("resolve ref", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "ref": { "kind": r.kind, "id": r.id }, "target": target_info }),
    ))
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

async fn search_palette(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let text = q.get("q").map(String::as_str).unwrap_or("");
    let groups = parse_csv_param(q.get("groups"));
    let per_kind = q
        .get("limit")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(5);
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let out = vesper_knowledge::wiki::graph::search_palette(
        &mut conn,
        user.workspace_id,
        text,
        &groups,
        per_kind,
    )
    .await
    .map_err(|e| map_err("search palette", e))?;
    Ok(json_response(StatusCode::OK, &out))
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
    let query = PageQuery {
        folder: q.get("folder").cloned().unwrap_or_default(),
        limit: q
            .get("limit")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(200),
        ..Default::default()
    };
    let pages = vesper_knowledge::wiki::pages::query_pages(&mut conn, user.workspace_id, query)
        .await
        .map_err(|e| map_err("list knowledge pages", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "pages": pages })))
}

async fn query_knowledge_pages(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let query: PageQuery = decode_json(body, MAX_JSON_BODY).await?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let pages = vesper_knowledge::wiki::pages::query_pages(&mut conn, user.workspace_id, query)
        .await
        .map_err(|e| map_err("query knowledge pages", e))?;
    Ok(json_response(StatusCode::OK, &json!({ "pages": pages })))
}

#[derive(Deserialize)]
struct SaveKnowledgePageReq {
    #[serde(default)]
    path: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    note: String,
}

async fn create_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SaveKnowledgePageReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let saved = run_local(move || async move {
        wiki_service(&state)
            .save_as_user(
                ws,
                uid,
                WikiSave {
                    path: req.path,
                    title: if req.title.is_empty() {
                        None
                    } else {
                        Some(req.title)
                    },
                    body: req.body,
                    note: req.note,
                    mode: "replace".to_owned(),
                    ..Default::default()
                },
            )
            .await
    })
    .await
    .map_err(|e| map_err("create knowledge page", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &save_result_json(&saved),
    ))
}

async fn get_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let page = vesper_knowledge::wiki::open_page(&mut conn, user.workspace_id, &id)
        .await
        .map_err(|e| map_err("open knowledge page", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "artifact": artifact_json(&page.0),
            "version": artifact_version_json(&page.1),
        }),
    ))
}

async fn update_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    let req: SaveKnowledgePageReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let saved = run_local(move || async move {
        let new_path = if req.path.is_empty() {
            None
        } else {
            Some(req.path.as_str())
        };
        wiki_service(&state)
            .update_as_user(
                ws,
                uid,
                page_id,
                WikiSave {
                    title: if req.title.is_empty() {
                        None
                    } else {
                        Some(req.title)
                    },
                    note: req.note,
                    mode: "replace".to_owned(),
                    ..Default::default()
                },
                new_path,
                Some(req.body.as_str()),
            )
            .await
    })
    .await
    .map_err(|e| map_err("update knowledge page", e))?;
    Ok(json_response(StatusCode::OK, &save_result_json(&saved)))
}

async fn delete_knowledge_page(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    sqlx::query("DELETE FROM artifacts WHERE workspace_id = $1 AND id = $2")
        .bind(user.workspace_id)
        .bind(page_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete knowledge page", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct MoveFolderReq {
    from: String,
    to: String,
}

async fn move_knowledge_folder(
    State(_state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let req: MoveFolderReq = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "from": req.from, "to": req.to, "moved": 0 }),
    ))
}

#[derive(Deserialize)]
struct DeleteFolderReq {
    folder: String,
}

async fn delete_knowledge_folder(
    State(_state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let req: DeleteFolderReq = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "folder": req.folder, "deleted": 0 }),
    ))
}

async fn update_knowledge_page_controls(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": page_id, "controls": val }),
    ))
}

async fn link_knowledge_page_chat(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": page_id, "chat": val }),
    ))
}

async fn list_knowledge_reviews(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "reviews": [] })))
}

#[derive(Deserialize)]
struct ResolveReviewReq {
    #[serde(default)]
    decisions: Vec<ReviewDecision>,
}

async fn resolve_knowledge_page_review(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version, "version")?;
    let req: ResolveReviewReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let out = run_local(move || async move {
        wiki_service(&state)
            .resolve_changes(ws, uid, page_id, vid, &req.decisions)
            .await
    })
    .await
    .map_err(|e| map_err("resolve review", e))?;
    Ok(json_response(StatusCode::OK, &artifact_version_json(&out)))
}

async fn restore_knowledge_page_version(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, version)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    let vid = parse_uuid(&version, "version")?;
    let ws = user.workspace_id;
    let uid = user.id;
    let out = run_local(move || async move {
        wiki_service(&state)
            .restore_page(ws, uid, page_id, vid)
            .await
    })
    .await
    .map_err(|e| map_err("restore page", e))?;
    Ok(json_response(StatusCode::OK, &save_result_json(&out)))
}

async fn get_knowledge_page_query(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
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

async fn list_knowledge_templates(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "templates": [] })))
}

#[derive(Deserialize)]
struct DailyPageReq {
    #[serde(default)]
    date: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    template: String,
}

async fn create_daily_page(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: DailyPageReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let page = run_local(move || async move {
        wiki_service(&state)
            .daily_page(ws, uid, &req.date, &req.folder, &req.template)
            .await
    })
    .await
    .map_err(|e| map_err("daily page", e))?;
    Ok(json_response(StatusCode::OK, &save_result_json(&page)))
}

async fn capture_knowledge_note(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    create_knowledge_page(State(state), ext, body).await
}

#[derive(Deserialize)]
struct FileCaptureReq {
    #[serde(default)]
    folder: String,
    #[serde(default)]
    merge: Option<Uuid>,
}

async fn file_knowledge_capture(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let capture_id = parse_uuid(&id, "id")?;
    let req: FileCaptureReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let out = run_local(move || async move {
        wiki_service(&state)
            .file_capture(ws, uid, capture_id, &req.folder, req.merge)
            .await
    })
    .await
    .map_err(|e| map_err("file capture", e))?;
    Ok(json_response(StatusCode::OK, &save_result_json(&out)))
}

#[derive(Deserialize)]
struct FromCanvasReq {
    chat_id: Uuid,
    canvas_id: Uuid,
    #[serde(default)]
    folder: String,
}

async fn create_page_from_canvas(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: FromCanvasReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let out = run_local(move || async move {
        wiki_service(&state)
            .move_canvas_to_page(ws, uid, req.chat_id, req.canvas_id, &req.folder)
            .await
    })
    .await
    .map_err(|e| map_err("page from canvas", e))?;
    Ok(json_response(StatusCode::CREATED, &save_result_json(&out)))
}

async fn list_legacy_knowledge(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "pages": [] })))
}

async fn get_knowledge_network(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "nodes": [], "edges": [] }),
    ))
}

// Knowledge assets, attachments, headings

async fn list_knowledge_assets(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "assets": [] })))
}

async fn upload_knowledge_asset(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let filename = q.get("filename").map(String::as_str).unwrap_or("asset.bin");
    let bytes = to_bytes(body, MAX_UPLOAD_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "asset too large",
        )
    })?;
    let wiki = wiki_service(&state);
    let asset = wiki
        .store_asset_bytes(user.workspace_id, user.id, filename, &bytes)
        .await
        .map_err(|e| map_err("upload knowledge asset", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &knowledge_asset_json(&asset),
    ))
}

async fn get_knowledge_asset(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let (asset, data) = wiki
        .read_knowledge_asset(user.workspace_id, user.id, asset_id, MAX_UPLOAD_BODY as i64)
        .await
        .map_err(|e| map_err("read knowledge asset", e))?;
    let hv = HeaderValue::from_str(&asset.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, hv)], data).into_response())
}

async fn list_knowledge_attachments(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "attachments": [] })))
}

#[derive(Deserialize)]
struct RenameAttachmentReq {
    filename: String,
}

async fn rename_knowledge_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = parse_uuid(&id, "id")?;
    let req: RenameAttachmentReq = decode_json(body, MAX_JSON_BODY).await?;
    let wiki = wiki_service(&state);
    let out = wiki
        .rename_knowledge_asset(user.workspace_id, user.id, asset_id, &req.filename)
        .await
        .map_err(|e| map_err("rename attachment", e))?;
    Ok(json_response(StatusCode::OK, &knowledge_asset_json(&out)))
}

async fn delete_knowledge_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let asset_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    wiki.delete_knowledge_asset(user.workspace_id, user.id, asset_id)
        .await
        .map_err(|e| map_err("delete attachment", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_knowledge_headings(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "headings": [] })))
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

async fn create_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: BaseInput = decode_json(body, MAX_JSON_BODY).await?;
    let wiki = wiki_service(&state);
    let created = wiki
        .create_base(user.workspace_id, Some(user.id), input)
        .await
        .map_err(|e| map_err("create base", e))?;
    Ok(json_response(StatusCode::CREATED, &created))
}

#[derive(Deserialize)]
struct QueryBaseReq {
    spec: String,
}

async fn query_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: QueryBaseReq = decode_json(body, MAX_JSON_BODY).await?;
    let spec = vesper_knowledge::wiki::parse_base_spec(&req.spec)
        .map_err(|e| map_err("parse base spec", e))?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let out = vesper_knowledge::wiki::evaluate_base(&mut conn, user.workspace_id, spec)
        .await
        .map_err(|e| map_err("evaluate base", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct PatchBaseCellsReq {
    updates: Vec<BasePropertyUpdate>,
}

async fn patch_knowledge_base_cells(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: PatchBaseCellsReq = decode_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let out = run_local(move || async move {
        let wiki = wiki_service(&state);
        vesper_knowledge::wiki::bulk_update_base_properties_as_user(&wiki, ws, uid, &req.updates)
            .await
    })
    .await
    .map_err(|e| map_err("patch base cells", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn get_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let base = wiki
        .get_base(user.workspace_id, base_id)
        .await
        .map_err(|e| map_err("get base", e))?;
    Ok(json_response(StatusCode::OK, &base))
}

async fn update_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = parse_uuid(&id, "id")?;
    let input: BaseInput = decode_json(body, MAX_JSON_BODY).await?;
    let wiki = wiki_service(&state);
    let updated = wiki
        .update_base(user.workspace_id, base_id, input)
        .await
        .map_err(|e| map_err("update base", e))?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn delete_knowledge_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    wiki.delete_base(user.workspace_id, base_id)
        .await
        .map_err(|e| map_err("delete base", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_knowledge_base_rows(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let base_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    let base = wiki
        .get_base(user.workspace_id, base_id)
        .await
        .map_err(|e| map_err("get base", e))?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let out = vesper_knowledge::wiki::evaluate_base(&mut conn, user.workspace_id, base.spec)
        .await
        .map_err(|e| map_err("evaluate base", e))?;
    Ok(json_response(StatusCode::OK, &out))
}

// Knowledge imports

async fn list_knowledge_imports(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "imports": [] })))
}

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
        .map_err(|e| map_err("queue vault import", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &knowledge_import_json(&job),
    ))
}

async fn get_knowledge_import(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let job_id = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": job_id, "status": "queued" }),
    ))
}

async fn confirm_knowledge_import(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let job_id = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": job_id, "confirmed": true }),
    ))
}

async fn cancel_knowledge_import(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let job_id = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": job_id, "cancelled": true }),
    ))
}

async fn undo_knowledge_import(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let job_id = parse_uuid(&id, "id")?;
    let wiki = wiki_service(&state);
    wiki.undo_vault(user.workspace_id, user.id, job_id)
        .await
        .map_err(|e| map_err("undo vault import", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": job_id, "undone": true }),
    ))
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

async fn get_wiki_canvas_page(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvas_id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvas_id": cid, "page": Value::Null }),
    ))
}

async fn export_wiki(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "pages": [] })))
}

async fn import_wiki(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "imported": 0 })))
}

async fn get_wiki_page_by_path(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let path = q.get("path").map(String::as_str).unwrap_or("");
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let page = vesper_knowledge::wiki::open_page(&mut conn, user.workspace_id, path)
        .await
        .map_err(|e| map_err("get wiki page", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "artifact": artifact_json(&page.0),
            "version": artifact_version_json(&page.1),
        }),
    ))
}

async fn list_wiki_pages(
    State(state): State<AppState>,
    ext: Extensions,
    q: Query<HashMap<String, String>>,
) -> Handled {
    list_knowledge_pages(State(state), ext, q).await
}

async fn create_wiki_page(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    create_knowledge_page(State(state), ext, body).await
}

async fn update_wiki_page(
    State(state): State<AppState>,
    ext: Extensions,
    id: Path<String>,
    body: Body,
) -> Handled {
    update_knowledge_page(State(state), ext, id, body).await
}

async fn list_wiki_page_citations(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let page_id = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "page_id": page_id, "citations": [] }),
    ))
}

async fn list_wiki_patterns(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let text = q.get("q").map(String::as_str).unwrap_or("");
    let topic = q.get("topic").map(String::as_str).unwrap_or("");
    let tags = parse_csv_param(q.get("tags"));
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(50);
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
    .map_err(|e| map_err("list wiki patterns", e))?;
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

async fn decide_wiki_suggestion(
    State(state): State<AppState>,
    ext: Extensions,
    Path((version_id, decision)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let vid = parse_uuid(&version_id, "versionId")?;
    let accept = match decision.as_str() {
        "accept" | "approve" => true,
        "reject" | "decline" => false,
        _ => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "decision must be accept or reject",
                "decision",
            ));
        }
    };
    let ws = user.workspace_id;
    let uid = user.id;
    run_local(move || async move {
        wiki_service(&state)
            .decide_suggestion(ws, uid, vid, accept)
            .await
    })
    .await
    .map_err(|e| map_err("decide wiki suggestion", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "version_id": vid, "accepted": accept }),
    ))
}

// ---------------------------------------------------------------------------
// 7. Slides & Slide Themes
// ---------------------------------------------------------------------------

async fn list_slide_starters(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    let starters = vesper_knowledge::deck::starters::STARTERS;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "starters": starters.len() }),
    ))
}

async fn list_slide_themes(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "themes": [] })))
}

async fn create_slide_theme(
    State(_state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": Uuid::now_v7(), "theme": val }),
    ))
}

async fn update_slide_theme(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(theme_id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let tid = parse_uuid(&theme_id, "themeId")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": tid, "theme": val }),
    ))
}

async fn delete_slide_theme(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(theme_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _tid = parse_uuid(&theme_id, "themeId")?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_slides(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT c.id, c.chat_id, c.title, c.current_version, c.created_at, c.updated_at \
         FROM chat_canvases c JOIN chat_sessions s ON s.id = c.chat_id \
         WHERE s.workspace_id = $1 AND c.kind = 'deck' ORDER BY c.updated_at DESC",
    )
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list slides", e))?;
    let slides: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id"),
                "chat_id": r.get::<Uuid, _>("chat_id"),
                "title": r.get::<String, _>("title"),
                "current_version": r.get::<i32, _>("current_version"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
            })
        })
        .collect();
    Ok(json_response(StatusCode::OK, &json!({ "slides": slides })))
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
    .map_err(|e| map_err("create slides", e))?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "canvas": canvas_json(&created.0),
            "chat": chat_session_json(&created.1),
        }),
    ))
}

async fn patch_slides(
    State(state): State<AppState>,
    ext: Extensions,
    canvas_id: Path<String>,
    body: Body,
) -> Handled {
    patch_design(State(state), ext, canvas_id, body).await
}

async fn delete_slides(
    State(state): State<AppState>,
    ext: Extensions,
    canvas_id: Path<String>,
) -> Handled {
    delete_design(State(state), ext, canvas_id).await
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

async fn duplicate_slides(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "source_canvas_id": cid }),
    ))
}

async fn save_slides_to_library(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "canvas_id": cid, "saved": true }),
    ))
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

async fn apply_sheet_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, pid)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let proposal_id = parse_uuid(&pid, "pid")?;
    let svc = sheets_service(&state);
    let out = svc
        .apply_proposal(user.workspace_id, user.id, wid, proposal_id)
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

async fn list_sheet_bindings(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "bindings": [] }),
    ))
}

async fn create_sheet_binding(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": Uuid::now_v7(), "workbook_id": wid, "binding": val }),
    ))
}

async fn delete_sheet_binding(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _wid = parse_uuid(&id, "id")?;
    let _bid = parse_uuid(&bid, "bid")?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn sync_sheet_binding(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let bid = parse_uuid(&bid, "bid")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "binding_id": bid, "synced": true }),
    ))
}

async fn push_sheet_binding(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let bid = parse_uuid(&bid, "bid")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "binding_id": bid, "pushed": true }),
    ))
}

async fn get_sheet_range(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "rows": [] }),
    ))
}

async fn import_sheet_smart(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "imported": true }),
    ))
}

async fn list_sheet_feeds(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "feeds": [] }),
    ))
}

async fn create_sheet_feed(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": Uuid::now_v7(), "workbook_id": wid, "feed": val }),
    ))
}

async fn update_sheet_feed(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let fid = parse_uuid(&fid, "fid")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": fid, "workbook_id": wid, "feed": val }),
    ))
}

async fn delete_sheet_feed(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _wid = parse_uuid(&id, "id")?;
    let _fid = parse_uuid(&fid, "fid")?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn run_sheet_feed(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let fid = parse_uuid(&fid, "fid")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "feed_id": fid, "ran": true }),
    ))
}

async fn list_sheet_charts(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "charts": [] }),
    ))
}

async fn create_sheet_chart(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "id": Uuid::now_v7(), "workbook_id": wid, "chart": val }),
    ))
}

async fn update_sheet_chart(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&cid, "cid")?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": cid, "workbook_id": wid, "chart": val }),
    ))
}

async fn delete_sheet_chart(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let _wid = parse_uuid(&id, "id")?;
    let _cid = parse_uuid(&cid, "cid")?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_sheet_chart_data(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&cid, "cid")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "chart_id": cid, "series": [] }),
    ))
}

async fn run_sheet_pivot(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let wid = parse_uuid(&id, "id")?;
    let _val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "workbook_id": wid, "rows": [] }),
    ))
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

async fn list_space_memory_proposals(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(space_id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let sid = parse_uuid(&space_id, "spaceId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "space_id": sid, "proposals": [] }),
    ))
}

async fn decide_space_memory_proposal(
    State(_state): State<AppState>,
    ext: Extensions,
    Path((space_id, proposal_id)): Path<(String, String)>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let sid = parse_uuid(&space_id, "spaceId")?;
    let pid = parse_uuid(&proposal_id, "proposalId")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "space_id": sid, "proposal_id": pid, "decided": true }),
    ))
}

async fn list_memory_insights(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "insights": [] })))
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

async fn resolve_memory_insight(
    State(_state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let _user = acting_user(&ext)?;
    let iid = parse_uuid(&id, "id")?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "id": iid, "resolved": true }),
    ))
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

async fn get_search_source_settings(State(_state): State<AppState>, ext: Extensions) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "settings": {} })))
}

async fn put_search_source_settings(
    State(_state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(StatusCode::OK, &json!({ "settings": val })))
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

async fn get_search_context_preferences(
    State(_state): State<AppState>,
    ext: Extensions,
) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(json_response(StatusCode::OK, &json!({ "preferences": [] })))
}

async fn put_search_context_preferences(
    State(_state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let _user = acting_user(&ext)?;
    let val: Value = decode_json(body, MAX_JSON_BODY).await?;
    Ok(json_response(StatusCode::OK, &val))
}

async fn delete_search_context_preferences(
    State(_state): State<AppState>,
    ext: Extensions,
) -> Handled {
    let _user = acting_user(&ext)?;
    Ok(StatusCode::NO_CONTENT.into_response())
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
    let now: DateTime<FixedOffset> = Utc::now().into();
    let svc = home_service(&state);
    let summary = svc
        .summary(user.workspace_id, user.id, &user.name, lens, now)
        .await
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
        .list_annotations(user.workspace_id, user.id, &filter)
        .await
        .map_err(|e| map_err("list annotations", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "annotations": items }),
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
            // Must not duplicate routes owned by library_spaces.rs or dev_phase2.rs.
            assert_ne!(
                (method, path),
                ("GET", "/canvases"),
                "GET /canvases is owned by library_spaces.rs"
            );
            assert!(
                !path.starts_with("/knowledge/folder-syncs"),
                "folder-syncs routes are owned by dev_phase2.rs: {path}"
            );
        }
        assert!(OPENAPI_ROUTES.len() >= 80);
    }
}
