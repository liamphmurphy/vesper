//! Remote client-side 3-way Live Folder Sync manifest & batch apply endpoints
//! (`/api/v1/knowledge/folder-syncs/{id}/{manifest,batch}`).
//!
//! Enables desktop and remote clients (`FolderSyncWatcher.swift`) to perform
//! 3-way Markdown + YAML frontmatter sync against a remote `vesper serve`
//! instance with **zero server filesystem access**, seeding initial watermarks
//! directly from `knowledge_folder_sync_files` and converting concurrent races
//! or overlapping hunk conflicts into pending Knowledge review suggestions.

use std::collections::{BTreeMap, HashMap};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Artifact, KnowledgeFolderSync, KnowledgeFolderSyncFile};
use vesper_knowledge::artifacts::{
    Actor as ArtifactActor, MAX_MARKDOWN_BYTES, NewVersion, NoteMetadata, Properties, SUGGESTED,
    Service as ArtifactService, add_version_tx, decode_properties, markdown as resolve_markdown,
    normalize_properties, reserved_property, valid_note_path, valid_page_title,
};
use vesper_knowledge::links;
use vesper_knowledge::wiki::{
    FolderSyncReport, SYNC_DIRECTION_BIDIRECTIONAL, SYNC_DIRECTION_PULL_ONLY, Save as WikiSave,
    Service as WikiService, split_frontmatter,
};
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_BATCH_BODY_BYTES: usize = 32 << 20;

const SYNC_COLS: &str = "id, workspace_id, user_id, local_path, knowledge_prefix, direction, \
    conflict_policy, enabled, files_synced, last_synced_at, last_error, created_at, updated_at";
const FILE_COLS: &str = "sync_id, rel_path, page_id, last_disk_hash, last_vesper_hash, \
    last_disk_mtime, last_synced_at";

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/knowledge/folder-syncs/{id}/manifest",
            get(get_folder_sync_manifest),
        )
        .route(
            "/api/v1/knowledge/folder-syncs/{id}/batch",
            post(apply_folder_sync_batch),
        )
}

// ---------------------------------------------------------------------------
// Wire DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct ManifestPageSnapshot {
    page_id: Uuid,
    rel_path: String,
    version_id: Uuid,
    sha256: String,
    content: String,
}

#[derive(Debug, Clone, Serialize)]
struct ManifestWatermark {
    rel_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_id: Option<Uuid>,
    last_disk_hash: String,
    last_vesper_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_content: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct FolderSyncManifestResponse {
    sync_id: Uuid,
    knowledge_prefix: String,
    direction: String,
    conflict_policy: String,
    enabled: bool,
    pages: Vec<ManifestPageSnapshot>,
    watermarks: Vec<ManifestWatermark>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct FolderSyncBatchRequest {
    upsert_pages: Vec<BatchUpsertPageOp>,
    delete_pages: Vec<BatchDeletePageOp>,
    conflict_suggestions: Vec<BatchConflictSuggestionOp>,
    watermarks: Vec<BatchWatermarkOp>,
    delete_watermarks: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BatchUpsertPageOp {
    rel_path: String,
    content: String,
    #[serde(default)]
    disk_sha256: Option<String>,
    #[serde(default)]
    base_version_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize)]
struct BatchDeletePageOp {
    rel_path: String,
    #[serde(default)]
    page_id: Option<Uuid>,
    #[serde(default)]
    base_version_id: Option<Uuid>,
}

#[derive(Debug, Clone, Deserialize)]
struct BatchConflictSuggestionOp {
    rel_path: String,
    #[serde(default)]
    page_id: Option<Uuid>,
    #[serde(default)]
    local_content: String,
    #[serde(default, rename = "remote_version_id")]
    _remote_version_id: Option<Uuid>,
    #[serde(default)]
    disk_sha256: Option<String>,
    #[serde(default)]
    vesper_sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct BatchWatermarkOp {
    rel_path: String,
    #[serde(default)]
    page_id: Option<Uuid>,
    disk_sha256: String,
    vesper_sha256: String,
}

#[derive(Debug, Clone, Serialize)]
struct AppliedPageOutcome {
    rel_path: String,
    page_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    version_id: Option<Uuid>,
    vesper_sha256: String,
    converted_to_suggestion: bool,
}

#[derive(Debug, Clone, Serialize)]
struct AppliedSuggestionOutcome {
    rel_path: String,
    page_id: Uuid,
    suggestion_version_id: Uuid,
}

/// Where the Mac client must write the local copy of a conflicted file. The
/// server owns the recorded path but never touches the folder.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct ConflictBackupOutcome {
    rel_path: String,
    conflict_path: String,
}

#[derive(Debug, Clone, Serialize)]
struct FolderSyncBatchResponse {
    sync_id: Uuid,
    conflict_backups: Vec<ConflictBackupOutcome>,
    applied_pages: Vec<AppliedPageOutcome>,
    deleted_pages: Vec<String>,
    suggestions: Vec<AppliedSuggestionOutcome>,
    report: FolderSyncReport,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn get_folder_sync_manifest(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let sync_id = parse_uuid(&id, "id")?;
    let binding = load_owned_binding(&state.pool, user.workspace_id, user.id, sync_id).await?;
    let prefix = clean_knowledge_prefix(&binding.knowledge_prefix);

    let note_rows =
        load_visible_published_notes(&state.pool, binding.workspace_id, binding.user_id).await?;
    let mut pages: Vec<ManifestPageSnapshot> = Vec::new();
    let mut page_by_rel: HashMap<String, ManifestPageSnapshot> = HashMap::new();

    for row in note_rows {
        let (Some(path), Some(body_md)) = (row.path.as_deref(), row.body_md.as_deref()) else {
            continue;
        };
        let Some(rel_path) = knowledge_path_to_rel_path(&prefix, path) else {
            continue;
        };
        let content = render_note_for_disk(&row.title, body_md, &row.properties);
        let sha256 = sha256_hex(content.as_bytes());
        let snap = ManifestPageSnapshot {
            page_id: row.id,
            rel_path: rel_path.clone(),
            version_id: row.version_id,
            sha256,
            content,
        };
        page_by_rel.insert(rel_path, snap.clone());
        pages.push(snap);
    }
    pages.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    let wm_rows = sqlx::query_as::<_, KnowledgeFolderSyncFile>(sqlx::AssertSqlSafe(format!(
        "SELECT {FILE_COLS} FROM knowledge_folder_sync_files WHERE sync_id = $1 ORDER BY rel_path ASC"
    )))
    .bind(binding.id)
    .fetch_all(&state.pool)
    .await
    .map_err(db_err)?;

    let mut watermarks = Vec::with_capacity(wm_rows.len());
    for wm in wm_rows {
        let mut base_content = None;
        if let Some(cur) = page_by_rel.get(&wm.rel_path)
            && !wm.last_vesper_hash.is_empty()
            && cur.sha256 == wm.last_vesper_hash
        {
            base_content = Some(cur.content.clone());
        } else if let Some(pid) = wm.page_id
            && !wm.last_vesper_hash.is_empty()
        {
            base_content = find_historical_base_content(
                &state.pool,
                binding.workspace_id,
                binding.user_id,
                pid,
                &wm.last_vesper_hash,
            )
            .await?;
        }

        watermarks.push(ManifestWatermark {
            rel_path: wm.rel_path,
            page_id: wm.page_id,
            last_disk_hash: wm.last_disk_hash,
            last_vesper_hash: wm.last_vesper_hash,
            base_content,
        });
    }

    Ok(no_store_json(
        StatusCode::OK,
        &FolderSyncManifestResponse {
            sync_id: binding.id,
            knowledge_prefix: prefix,
            direction: binding.direction,
            conflict_policy: binding.conflict_policy,
            enabled: binding.enabled,
            pages,
            watermarks,
        },
    ))
}

async fn apply_folder_sync_batch(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sync_id = parse_uuid(&id, "id")?;
    let req: FolderSyncBatchRequest = decode_json(body, MAX_BATCH_BODY_BYTES).await?;
    let binding = load_owned_binding(&state.pool, user.workspace_id, user.id, sync_id).await?;
    if !binding.enabled {
        return Err(AppError::conflict("Folder sync is disabled").into());
    }
    let prefix = clean_knowledge_prefix(&binding.knowledge_prefix);
    let ws = binding.workspace_id;
    let uid = binding.user_id;

    let can_accept_disk_mutations = binding.direction == SYNC_DIRECTION_BIDIRECTIONAL
        || binding.direction == SYNC_DIRECTION_PULL_ONLY;

    let wiki = wiki_service(&state);
    let mut report = FolderSyncReport {
        sync_id: binding.id,
        ..FolderSyncReport::default()
    };
    let mut applied_pages: Vec<AppliedPageOutcome> = Vec::new();
    let mut deleted_pages: Vec<String> = Vec::new();
    let mut suggestions: Vec<AppliedSuggestionOutcome> = Vec::new();
    let mut conflict_backups: Vec<ConflictBackupOutcome> = Vec::new();

    // 1. Apply upserts (new or modified local files / clean 3-way merges).
    if can_accept_disk_mutations {
        for op in &req.upsert_pages {
            let rel_path = match validate_rel_markdown_path(&op.rel_path) {
                Ok(p) => p,
                Err(msg) => {
                    report.errors.push(format!("upsert {}: {msg}", op.rel_path));
                    continue;
                }
            };
            if op.content.len() > MAX_MARKDOWN_BYTES {
                report.skipped += 1;
                continue;
            }
            if op.content.trim().is_empty() {
                report.skipped += 1;
                continue;
            }

            let disk_hash = op
                .disk_sha256
                .clone()
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| sha256_hex(op.content.as_bytes()));
            let page_path = rel_path_to_knowledge_path(&prefix, &rel_path);

            // Detect create-vs-create optimistic concurrency race when `base_version_id` is None
            // (client believed no remote page existed yet, but one was concurrently created).
            let existing_note = find_visible_note_by_path(&state.pool, ws, uid, &page_path).await?;
            if op.base_version_id.is_none()
                && let Some(existing) = &existing_note
                && let Some(cur_vid) = existing.current_version_id
            {
                let cur_hash =
                    current_rendered_hash(&state.pool, ws, uid, existing, cur_vid).await?;
                if cur_hash == disk_hash {
                    upsert_watermark_row(
                        &state.pool,
                        binding.id,
                        &rel_path,
                        Some(existing.id),
                        &disk_hash,
                        &cur_hash,
                    )
                    .await?;
                    report.unchanged += 1;
                    continue;
                }

                match record_conflict_suggestion(
                    &wiki,
                    ws,
                    uid,
                    Some(existing.id),
                    &page_path,
                    &rel_path,
                    &op.content,
                )
                .await
                {
                    Ok((pid, svid)) => {
                        upsert_watermark_row(
                            &state.pool,
                            binding.id,
                            &rel_path,
                            Some(pid),
                            &disk_hash,
                            &cur_hash,
                        )
                        .await?;
                        suggestions.push(AppliedSuggestionOutcome {
                            rel_path: rel_path.clone(),
                            page_id: pid,
                            suggestion_version_id: svid,
                        });
                        applied_pages.push(AppliedPageOutcome {
                            rel_path,
                            page_id: pid,
                            version_id: Some(svid),
                            vesper_sha256: cur_hash,
                            converted_to_suggestion: true,
                        });
                        report.conflicts += 1;
                    }
                    Err(e) => {
                        report
                            .errors
                            .push(format!("suggestion fallback {rel_path}: {e}"));
                    }
                }
                continue;
            }

            let (parsed_body, title, props) = parse_disk_markdown(&op.content);
            let save_res = wiki
                .save_as_user(
                    ws,
                    uid,
                    WikiSave {
                        path: page_path.clone(),
                        body: parsed_body.clone(),
                        title,
                        properties: Some(props),
                        base_id: op.base_version_id,
                        note: "Synced from local folder".to_owned(),
                        ..WikiSave::default()
                    },
                )
                .await;

            match save_res {
                Ok(saved) => {
                    let version_props = saved
                        .version
                        .as_ref()
                        .map(|v| v.properties.clone())
                        .unwrap_or(Value::Null);
                    let rendered =
                        render_note_for_disk(&saved.note.title, &parsed_body, &version_props);
                    let vesper_hash = sha256_hex(rendered.as_bytes());
                    let vid = saved
                        .version
                        .as_ref()
                        .map(|v| v.id)
                        .or(saved.note.current_version_id);

                    upsert_watermark_row(
                        &state.pool,
                        binding.id,
                        &rel_path,
                        Some(saved.note.id),
                        &disk_hash,
                        &vesper_hash,
                    )
                    .await?;
                    applied_pages.push(AppliedPageOutcome {
                        rel_path,
                        page_id: saved.note.id,
                        version_id: vid,
                        vesper_sha256: vesper_hash,
                        converted_to_suggestion: false,
                    });
                    report.pulled += 1;
                }
                Err(AppError::Conflict { .. }) => {
                    // Concurrent remote edit raced after manifest fetch -> automatically convert to review suggestion!
                    let latest =
                        find_visible_note_by_path(&state.pool, ws, uid, &page_path).await?;
                    let latest_id = latest.as_ref().map(|a| a.id);
                    let latest_hash =
                        match (&latest, latest.as_ref().and_then(|a| a.current_version_id)) {
                            (Some(a), Some(cv)) => {
                                current_rendered_hash(&state.pool, ws, uid, a, cv).await?
                            }
                            _ => String::new(),
                        };

                    match record_conflict_suggestion(
                        &wiki,
                        ws,
                        uid,
                        latest_id,
                        &page_path,
                        &rel_path,
                        &op.content,
                    )
                    .await
                    {
                        Ok((pid, svid)) => {
                            upsert_watermark_row(
                                &state.pool,
                                binding.id,
                                &rel_path,
                                Some(pid),
                                &disk_hash,
                                &latest_hash,
                            )
                            .await?;
                            suggestions.push(AppliedSuggestionOutcome {
                                rel_path: rel_path.clone(),
                                page_id: pid,
                                suggestion_version_id: svid,
                            });
                            applied_pages.push(AppliedPageOutcome {
                                rel_path,
                                page_id: pid,
                                version_id: Some(svid),
                                vesper_sha256: latest_hash,
                                converted_to_suggestion: true,
                            });
                            report.conflicts += 1;
                        }
                        Err(e) => {
                            report
                                .errors
                                .push(format!("race suggestion {rel_path}: {e}"));
                        }
                    }
                }
                Err(e) => {
                    report.errors.push(format!("upsert {rel_path}: {e}"));
                }
            }
        }

        // 2. Apply remote deletions (guarded by `base_version_id` optimistic concurrency).
        for op in &req.delete_pages {
            let rel_path = match validate_rel_markdown_path(&op.rel_path) {
                Ok(p) => p,
                Err(msg) => {
                    report.errors.push(format!("delete {}: {msg}", op.rel_path));
                    continue;
                }
            };
            let page_path = rel_path_to_knowledge_path(&prefix, &rel_path);
            let target = if let Some(pid) = op.page_id {
                find_visible_note_by_id(&state.pool, ws, uid, pid).await?
            } else {
                find_visible_note_by_path(&state.pool, ws, uid, &page_path).await?
            };

            let Some(note) = target else {
                delete_watermark_row(&state.pool, binding.id, &rel_path).await?;
                continue;
            };

            if let (Some(expected_vid), Some(actual_vid)) =
                (op.base_version_id, note.current_version_id)
                && expected_vid != actual_vid
            {
                // Remote page changed concurrently while local file was deleted: refuse destructive delete.
                report.conflicts += 1;
                continue;
            }

            match wiki.delete_page_as_user(ws, uid, note.id).await {
                Ok(()) | Err(AppError::NotFound) => {
                    delete_watermark_row(&state.pool, binding.id, &rel_path).await?;
                    deleted_pages.push(rel_path);
                    report.deleted += 1;
                }
                Err(e) => {
                    report.errors.push(format!("delete {rel_path}: {e}"));
                }
            }
        }

        // 3. Record 3-way conflict suggestions without clobbering published remote pages.
        for op in &req.conflict_suggestions {
            let rel_path = match validate_rel_markdown_path(&op.rel_path) {
                Ok(p) => p,
                Err(msg) => {
                    report
                        .errors
                        .push(format!("conflict {}: {msg}", op.rel_path));
                    continue;
                }
            };
            if op.local_content.len() > MAX_MARKDOWN_BYTES {
                report.skipped += 1;
                continue;
            }

            let page_path = rel_path_to_knowledge_path(&prefix, &rel_path);
            if op.local_content.trim().is_empty() {
                // Local deletion collided with a remote edit: preserve the remote page untouched
                // and record an open conflict marker so the user can review.
                if let Some(pid) = op.page_id {
                    let vhash = op.vesper_sha256.as_deref().unwrap_or("");
                    match record_sync_conflict_row(
                        &state.pool,
                        &binding,
                        &rel_path,
                        Some(pid),
                        "",
                        vhash,
                    )
                    .await
                    {
                        // No local content survives a deletion, so there is nothing to back up.
                        Ok(_) => {}
                        Err(e) => {
                            tracing::warn!(sync_id = %binding.id, %rel_path, error = %e, "failed to record folder sync conflict");
                            report
                                .errors
                                .push(format!("conflict record {rel_path}: {e}"));
                        }
                    }
                }
                report.conflicts += 1;
                continue;
            }

            let disk_hash = op
                .disk_sha256
                .clone()
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| sha256_hex(op.local_content.as_bytes()));

            match record_conflict_suggestion(
                &wiki,
                ws,
                uid,
                op.page_id,
                &page_path,
                &rel_path,
                &op.local_content,
            )
            .await
            {
                Ok((pid, svid)) => {
                    let vhash = match op.vesper_sha256.as_deref().filter(|s| !s.is_empty()) {
                        Some(h) => h.to_owned(),
                        None => {
                            if let Some(note) =
                                find_visible_note_by_id(&state.pool, ws, uid, pid).await?
                                && let Some(cv) = note.current_version_id
                            {
                                current_rendered_hash(&state.pool, ws, uid, &note, cv).await?
                            } else {
                                String::new()
                            }
                        }
                    };
                    upsert_watermark_row(
                        &state.pool,
                        binding.id,
                        &rel_path,
                        Some(pid),
                        &disk_hash,
                        &vhash,
                    )
                    .await?;
                    match record_sync_conflict_row(
                        &state.pool,
                        &binding,
                        &rel_path,
                        Some(pid),
                        &disk_hash,
                        &vhash,
                    )
                    .await
                    {
                        Ok(conflict_path) => conflict_backups.push(ConflictBackupOutcome {
                            rel_path: rel_path.clone(),
                            conflict_path,
                        }),
                        Err(e) => {
                            tracing::warn!(sync_id = %binding.id, %rel_path, error = %e, "failed to record folder sync conflict");
                            report
                                .errors
                                .push(format!("conflict record {rel_path}: {e}"));
                        }
                    }
                    suggestions.push(AppliedSuggestionOutcome {
                        rel_path,
                        page_id: pid,
                        suggestion_version_id: svid,
                    });
                    report.conflicts += 1;
                }
                Err(e) => {
                    report
                        .errors
                        .push(format!("conflict suggestion {rel_path}: {e}"));
                }
            }
        }
    }

    // 4. Advance watermarks for client-applied `WriteLocal` / `DeleteLocal` actions.
    for wm in &req.watermarks {
        let Ok(rel_path) = validate_rel_markdown_path(&wm.rel_path) else {
            continue;
        };
        upsert_watermark_row(
            &state.pool,
            binding.id,
            &rel_path,
            wm.page_id,
            &wm.disk_sha256,
            &wm.vesper_sha256,
        )
        .await?;
        report.pushed += 1;
    }
    for rel in &req.delete_watermarks {
        if let Ok(rel_path) = validate_rel_markdown_path(rel) {
            delete_watermark_row(&state.pool, binding.id, &rel_path).await?;
            report.deleted += 1;
        }
    }

    // 5. Update `knowledge_folder_syncs` status & emit `wiki.*` Hub invalidation events.
    let tracked_files: i64 = sqlx::query_scalar::<_, i32>(
        "SELECT count(*)::int FROM knowledge_folder_sync_files WHERE sync_id = $1",
    )
    .bind(binding.id)
    .fetch_one(&state.pool)
    .await
    .map_or(0, i64::from);

    report.total = tracked_files;
    let last_err = report
        .errors
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");

    sqlx::query(
        "UPDATE knowledge_folder_syncs
         SET files_synced = $2,
             last_synced_at = now(),
             last_error = $3,
             updated_at = now()
         WHERE id = $1",
    )
    .bind(binding.id)
    .bind(i32::try_from(tracked_files).unwrap_or(i32::MAX))
    .bind(&last_err)
    .execute(&state.pool)
    .await
    .map_err(db_err)?;

    let mutated_wiki =
        !applied_pages.is_empty() || !deleted_pages.is_empty() || !suggestions.is_empty();
    if mutated_wiki {
        state.hub.publish(&json!({
            "type": "wiki.updated",
            "workspace_id": ws.to_string(),
            "sync_id": binding.id.to_string(),
            "upserted": applied_pages.len(),
            "deleted": deleted_pages.len(),
            "suggestions": suggestions.len(),
        }));
        state.hub.publish(&json!({
            "type": "knowledge.updated",
            "workspace_id": ws.to_string(),
            "sync_id": binding.id.to_string(),
        }));
        if !suggestions.is_empty() {
            state.hub.publish(&json!({
                "type": "wiki.suggestion_created",
                "workspace_id": ws.to_string(),
                "sync_id": binding.id.to_string(),
                "count": suggestions.len(),
            }));
            state.hub.publish(&json!({
                "type": "artifact.updated",
                "workspace_id": ws.to_string(),
            }));
        }
    }

    Ok(no_store_json(
        StatusCode::OK,
        &FolderSyncBatchResponse {
            sync_id: binding.id,
            applied_pages,
            deleted_pages,
            suggestions,
            conflict_backups,
            report,
        },
    ))
}

// ---------------------------------------------------------------------------
// Storage, Rendering & Review Suggestion Helpers (Zero Server FS Access)
// ---------------------------------------------------------------------------

fn wiki_service(state: &AppState) -> WikiService {
    WikiService::new(
        state.pool.clone(),
        ArtifactService {
            pool: state.pool.clone(),
            blobs: Some(std::sync::Arc::clone(&state.blobs)),
            bucket: ARTIFACT_BUCKET.to_owned(),
        },
    )
}

async fn load_owned_binding(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    sync_id: Uuid,
) -> Result<KnowledgeFolderSync, ApiError> {
    sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
        "SELECT {SYNC_COLS} FROM knowledge_folder_syncs \
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(sync_id)
    .bind(ws)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| ApiError::from(AppError::NotFound))
}

#[derive(sqlx::FromRow)]
struct PublishedNoteRow {
    id: Uuid,
    version_id: Uuid,
    path: Option<String>,
    title: String,
    body_md: Option<String>,
    properties: Value,
}

async fn load_visible_published_notes(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
) -> Result<Vec<PublishedNoteRow>, ApiError> {
    sqlx::query_as::<_, PublishedNoteRow>(
        "SELECT ar.id, v.id AS version_id, ar.path, ar.title, v.body_md, v.properties
         FROM artifacts ar
         JOIN artifact_versions v ON v.id = ar.current_version_id
         WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid)
           AND ar.workspace_id = $1
           AND ar.type = 'note'
         ORDER BY lower(ar.path)",
    )
    .bind(ws)
    .bind(viewer)
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

#[derive(sqlx::FromRow)]
struct HistoricalVersionRow {
    title: String,
    body_md: Option<String>,
    properties: Value,
}

async fn find_historical_base_content(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
    page_id: Uuid,
    want_vesper_hash: &str,
) -> Result<Option<String>, ApiError> {
    let rows = sqlx::query_as::<_, HistoricalVersionRow>(
        "SELECT ar.title, v.body_md, v.properties
         FROM artifact_versions v
         JOIN artifacts ar ON ar.id = v.artifact_id
         WHERE ar.id = $1
           AND ar.workspace_id = $2
           AND artifact_visible(ar.audience, ar.owner_user_id, $3::uuid)
           AND v.state = 'published'
         ORDER BY v.seq DESC
         LIMIT 15",
    )
    .bind(page_id)
    .bind(ws)
    .bind(viewer)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    for row in rows {
        let Some(body) = row.body_md.as_deref() else {
            continue;
        };
        let rendered = render_note_for_disk(&row.title, body, &row.properties);
        if sha256_hex(rendered.as_bytes()) == want_vesper_hash {
            return Ok(Some(rendered));
        }
    }
    Ok(None)
}

async fn find_visible_note_by_path(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
    page_path: &str,
) -> Result<Option<Artifact>, ApiError> {
    let mut conn = pool.acquire().await.map_err(db_err)?;
    let normalized = valid_note_path(page_path).map_err(ApiError::from)?;
    let found = links::get_note_by_path(&mut conn, ws, &normalized, Some(viewer))
        .await
        .map_err(ApiError::from)?;
    if found.is_some() {
        return Ok(found);
    }
    links::find_note_by_alias(&mut conn, ws, &normalized, Some(viewer))
        .await
        .map_err(ApiError::from)
}

async fn find_visible_note_by_id(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
    page_id: Uuid,
) -> Result<Option<Artifact>, ApiError> {
    let sql = format!(
        "SELECT {} FROM artifacts \
         WHERE id = $1 AND workspace_id = $2 AND type = 'note' \
           AND artifact_visible(audience, owner_user_id, $3::uuid)",
        links::resolve::ARTIFACT_COLUMNS
    );
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(page_id)
        .bind(ws)
        .bind(viewer)
        .fetch_optional(pool)
        .await
        .map_err(db_err)
}

async fn current_rendered_hash(
    pool: &PgPool,
    ws: Uuid,
    viewer: Uuid,
    note: &Artifact,
    version_id: Uuid,
) -> Result<String, ApiError> {
    let row: Option<(Option<String>, Value)> = sqlx::query_as(
        "SELECT v.body_md, v.properties
         FROM artifact_versions v
         JOIN artifacts ar ON ar.id = v.artifact_id
         WHERE v.id = $1
           AND ar.id = $2
           AND ar.workspace_id = $3
           AND artifact_visible(ar.audience, ar.owner_user_id, $4::uuid)",
    )
    .bind(version_id)
    .bind(note.id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some((Some(body), props)) = row else {
        return Ok(String::new());
    };
    let rendered = render_note_for_disk(&note.title, &body, &props);
    Ok(sha256_hex(rendered.as_bytes()))
}

/// Inserts a pending `SUGGESTED` version on an existing Knowledge note (or creates a
/// `SUGGESTED` note when the remote page was concurrently deleted) so conflicting
/// local edits enter Vesper's standard Knowledge review queue with per-hunk diffs.
async fn record_conflict_suggestion(
    wiki: &WikiService,
    ws: Uuid,
    user_id: Uuid,
    hint_page_id: Option<Uuid>,
    page_path: &str,
    rel_path: &str,
    raw_local_markdown: &str,
) -> Result<(Uuid, Uuid), AppError> {
    let (parsed_body, parsed_title, props) = parse_disk_markdown(raw_local_markdown);
    let clean_path = valid_note_path(page_path)?;
    let title_checked = match parsed_title {
        Some(t) => Some(valid_page_title(&t)?),
        None => None,
    };
    let raw_props = normalize_properties(&props)?;
    let note_label = format!("Folder sync conflict proposal ({rel_path})");

    pageview::person(user_id, async {
        let mut tx = wiki.pool.begin().await.map_err(app_db_err)?;
        let actor = ArtifactActor {
            kind: "user".to_owned(),
            id: user_id,
        };

        let existing = find_locked_note_tx(&mut tx, ws, user_id, hint_page_id, &clean_path).await?;

        if let Some(artifact) = existing {
            let resolved = resolve_markdown(&parsed_body).await?;
            let ver = add_version_tx(
                &mut tx,
                &artifact,
                resolved,
                &actor,
                &NewVersion {
                    note: note_label,
                    state: SUGGESTED.to_owned(),
                    based_on: artifact.current_version_id,
                    properties: Some(raw_props),
                    ..NewVersion::default()
                },
            )
            .await?;
            tx.commit().await.map_err(app_db_err)?;
            Ok((artifact.id, ver.id))
        } else {
            let created = wiki
                .artifacts
                .create_note_tx(
                    &mut tx,
                    ws,
                    &actor,
                    &clean_path,
                    &parsed_body,
                    SUGGESTED,
                    Some(NoteMetadata {
                        title: title_checked.unwrap_or_default(),
                        properties: Some(raw_props),
                        audience: String::new(),
                    }),
                )
                .await?;
            let ver_id: Uuid = sqlx::query_scalar(
                "SELECT id FROM artifact_versions WHERE artifact_id = $1 ORDER BY seq DESC LIMIT 1",
            )
            .bind(created.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(app_db_err)?;
            tx.commit().await.map_err(app_db_err)?;
            Ok((created.id, ver_id))
        }
    })
    .await
}

async fn find_locked_note_tx(
    conn: &mut PgConnection,
    ws: Uuid,
    viewer: Uuid,
    hint_page_id: Option<Uuid>,
    clean_path: &str,
) -> Result<Option<Artifact>, AppError> {
    let lock_sql = format!(
        "SELECT {} FROM artifacts \
         WHERE id = $1 AND workspace_id = $2 AND type = 'note' \
           AND artifact_visible(audience, owner_user_id, $3::uuid) \
         FOR UPDATE",
        links::resolve::ARTIFACT_COLUMNS
    );
    if let Some(pid) = hint_page_id
        && let Some(found) = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(lock_sql.as_str()))
            .bind(pid)
            .bind(ws)
            .bind(viewer)
            .fetch_optional(&mut *conn)
            .await
            .map_err(app_db_err)?
    {
        return Ok(Some(found));
    }

    let mut by_path = links::get_note_by_path(&mut *conn, ws, clean_path, Some(viewer)).await?;
    if by_path.is_none() {
        by_path = links::find_note_by_alias(&mut *conn, ws, clean_path, Some(viewer)).await?;
    }
    let Some(found) = by_path else {
        return Ok(None);
    };
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(lock_sql.as_str()))
        .bind(found.id)
        .bind(ws)
        .bind(viewer)
        .fetch_optional(&mut *conn)
        .await
        .map_err(app_db_err)
}

async fn upsert_watermark_row(
    pool: &PgPool,
    sync_id: Uuid,
    rel_path: &str,
    page_id: Option<Uuid>,
    disk_hash: &str,
    vesper_hash: &str,
) -> Result<(), ApiError> {
    let now: DateTime<Utc> = Utc::now();
    sqlx::query(
        "INSERT INTO knowledge_folder_sync_files (
           sync_id, rel_path, page_id, last_disk_hash, last_vesper_hash, last_disk_mtime, last_synced_at
         ) VALUES ($1, $2, $3, $4, $5, $6, now())
         ON CONFLICT (sync_id, rel_path) DO UPDATE SET
           page_id = EXCLUDED.page_id,
           last_disk_hash = EXCLUDED.last_disk_hash,
           last_vesper_hash = EXCLUDED.last_vesper_hash,
           last_disk_mtime = EXCLUDED.last_disk_mtime,
           last_synced_at = now()",
    )
    .bind(sync_id)
    .bind(rel_path)
    .bind(page_id)
    .bind(disk_hash)
    .bind(vesper_hash)
    .bind(now)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn delete_watermark_row(
    pool: &PgPool,
    sync_id: Uuid,
    rel_path: &str,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM knowledge_folder_sync_files WHERE sync_id = $1 AND rel_path = $2")
        .bind(sync_id)
        .bind(rel_path)
        .execute(pool)
        .await
        .map_err(db_err)?;
    Ok(())
}

async fn record_sync_conflict_row(
    pool: &PgPool,
    binding: &KnowledgeFolderSync,
    rel_path: &str,
    page_id: Option<Uuid>,
    disk_hash: &str,
    vesper_hash: &str,
) -> Result<String, sqlx::Error> {
    let conflict_path = conflict_backup_path(rel_path, Utc::now());
    sqlx::query(
        "INSERT INTO knowledge_folder_sync_conflicts (
           sync_id, workspace_id, user_id, rel_path, conflict_path, page_id, disk_hash, vesper_hash, status
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'open')",
    )
    .bind(binding.id)
    .bind(binding.workspace_id)
    .bind(binding.user_id)
    .bind(rel_path)
    .bind(&conflict_path)
    .bind(page_id)
    .bind(disk_hash)
    .bind(vesper_hash)
    .execute(pool)
    .await?;
    Ok(conflict_path)
}

/// Sibling path (relative to the synced folder) where the Mac client writes
/// the local copy of a conflicted file. The scanner skips these names.
fn conflict_backup_path(rel_path: &str, at: DateTime<Utc>) -> String {
    let ext = markdown_ext(rel_path);
    let stem = &rel_path[..rel_path.len() - ext.len()];
    format!("{stem}.vesper-conflict-{}{ext}", at.format("%Y%m%d-%H%M%S"))
}

/// Parses optional YAML frontmatter + Markdown body identically to `FolderSyncService::import_disk_markdown`.
fn parse_disk_markdown(raw: &str) -> (String, Option<String>, Properties) {
    let (body, mut props) = match split_frontmatter(raw) {
        Ok(v) => v,
        Err(_) => (
            raw.replace("\r\n", "\n")
                .trim_start_matches('\u{feff}')
                .to_owned(),
            Properties::new(),
        ),
    };
    let title = props
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    props.retain(|k, _| !reserved_property(k));
    let body = if body.trim().is_empty() {
        "\n".to_owned()
    } else {
        body
    };
    (body, title, props)
}

/// Renders a Knowledge note (`title`, `body_md`, `properties`) identically to
/// `vesper_knowledge::wiki::folder_sync::render_note_for_disk` so seeded
/// `knowledge_folder_sync_files.last_vesper_hash` watermarks match byte-for-byte.
fn render_note_for_disk(title: &str, body: &str, raw_props: &Value) -> String {
    let props = decode_properties(raw_props);
    let mut cleaned: BTreeMap<String, Value> = props
        .into_iter()
        .filter(|(k, _)| !reserved_property(k) && k != "vesper_unindexed_aliases")
        .collect();
    let mut body = body.replace("\r\n", "\n");
    if cleaned.is_empty() {
        if !body.ends_with('\n') {
            body.push('\n');
        }
        return body;
    }
    let mut out = String::from("---\n");
    if !title.is_empty() {
        cleaned.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    let mut map = serde_yaml::Mapping::new();
    for (k, v) in &cleaned {
        if let Ok(y) = serde_yaml::to_value(v) {
            map.insert(serde_yaml::Value::String(k.clone()), y);
        }
    }
    if let Ok(y) = serde_yaml::to_string(&map) {
        out.push_str(&y);
    }
    out.push_str("---\n\n");
    out.push_str(body.trim_start_matches('\n'));
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn clean_knowledge_prefix(raw: &str) -> String {
    raw.replace('\\', "/").trim().trim_matches('/').to_owned()
}

fn markdown_ext(p: &str) -> &str {
    for (i, c) in p.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return &p[i..];
        }
    }
    ""
}

fn validate_rel_markdown_path(raw: &str) -> Result<String, &'static str> {
    let rel = raw.trim();
    if rel.is_empty()
        || rel == "."
        || rel.contains('\\')
        || rel.contains('\0')
        || rel.starts_with('/')
        || rel.ends_with('/')
    {
        return Err("invalid relative path");
    }
    if !rel
        .split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !seg.starts_with('.'))
    {
        return Err("hidden or parent traversal segments are not allowed");
    }
    let ext = markdown_ext(rel);
    if !ext.eq_ignore_ascii_case(".md") && !ext.eq_ignore_ascii_case(".markdown") {
        return Err("only .md or .markdown paths are synced");
    }
    Ok(rel.to_owned())
}

fn rel_path_to_knowledge_path(prefix: &str, rel: &str) -> String {
    let ext = markdown_ext(rel);
    let base = &rel[..rel.len() - ext.len()];
    if prefix.is_empty() {
        base.to_owned()
    } else {
        format!("{prefix}/{base}")
    }
}

fn knowledge_path_to_rel_path(prefix: &str, note_path: &str) -> Option<String> {
    let np = note_path.trim().trim_matches('/');
    if np.is_empty() {
        return None;
    }
    if prefix.is_empty() {
        return Some(format!("{np}.md"));
    }
    let want = format!("{}/", prefix.to_lowercase());
    if !np.to_lowercase().starts_with(&want) {
        return None;
    }
    let sub = np.get(prefix.len() + 1..)?;
    if sub.is_empty() {
        return None;
    }
    Some(format!("{sub}.md"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

// ---------------------------------------------------------------------------
// HTTP JSON / Error Plumbing
// ---------------------------------------------------------------------------

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("{field}: must be a UUID"),
            field,
        )
    })
}

async fn decode_json<T: serde::de::DeserializeOwned>(
    body: Body,
    max_bytes: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, max_bytes).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn no_store_json(status: StatusCode, value: &impl Serialize) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn app_db_err(e: sqlx::Error) -> AppError {
    match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        other => AppError::internal(other),
    }
}

fn db_err(e: sqlx::Error) -> ApiError {
    ApiError::from(app_db_err(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_backup_path_is_a_skipped_sibling() {
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .expect("ts")
            .with_timezone(&Utc);
        let path = conflict_backup_path("Notes/Plan.md", at);
        assert_eq!(path, "Notes/Plan.vesper-conflict-20260102-030405.md");
        assert!(validate_rel_markdown_path(&path).is_ok());
    }

    #[test]
    fn render_and_path_mapping_parity() {
        assert_eq!(
            knowledge_path_to_rel_path("Vault/Notes", "Vault/Notes/Architecture/Sync"),
            Some("Architecture/Sync.md".to_owned())
        );
        assert_eq!(
            knowledge_path_to_rel_path("Vault/Notes", "Other/Page"),
            None
        );
        assert_eq!(
            rel_path_to_knowledge_path("Vault/Notes", "Architecture/Sync.md"),
            "Vault/Notes/Architecture/Sync"
        );
        assert!(validate_rel_markdown_path("Architecture/Sync.md").is_ok());
        assert!(validate_rel_markdown_path("../secret.md").is_err());
        assert!(validate_rel_markdown_path(".obsidian/app.md").is_err());
        assert!(validate_rel_markdown_path("notes/image.png").is_err());

        let plain = render_note_for_disk("Sync", "# Hello\n", &json!({}));
        assert_eq!(plain, "# Hello\n");

        let with_props = render_note_for_disk("Sync", "# Hello\n", &json!({"status": "ready"}));
        assert!(with_props.starts_with("---\n"));
        assert!(with_props.contains("status: ready\n"));
        assert!(with_props.contains("title: Sync\n"));
        assert!(with_props.ends_with("---\n\n# Hello\n"));
    }
}
