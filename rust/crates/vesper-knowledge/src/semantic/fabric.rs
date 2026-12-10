//! Port of `server/internal/semantic/fabric.go`: the Universal Context
//! Fabric: recordings, mail, calendar, reader annotations and sheets joined to
//! the page/memory/chat/library index, per-source recall privacy settings,
//! unified workspace search, and Space-anchored related context.
//!
//! Timestamps are formatted in UTC (Go formats in the server's local zone) and
//! `fmt.Sprint` of decoded JSON values is reproduced by [`go_sprint`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{SemanticEmbedding, SemanticSourceSetting};

use super::f16::{decode_vector, dot_f16, normalize};
use super::recall::{build_corpus_idf, corroboration_score, query_features};
use super::rrf::{Chunk, chunk_markdown, clip_snippet, cmp_f64};
use super::service::{
    DEFAULT_CHUNK_CHARS, DEFAULT_CHUNK_OVERLAP, DocMeta, Entry, IndexPass, KIND_CHAT, KIND_LIBRARY,
    KIND_MEMORY, KIND_PAGE, Match, Service, memory_visible, min_search_similarity, page_visible,
};
use super::store::{self, SourceRecording};
use crate::memory::{Owner, Scope};

pub const KIND_RECORDING: &str = "recording";
pub const KIND_MAIL: &str = "mail";
pub const KIND_CALENDAR: &str = "calendar";
pub const KIND_ANNOTATION: &str = "annotation";
pub const KIND_SHEET: &str = "sheet";
/// Virtual anchor kind for Space-level Related Context.
pub const KIND_SPACE: &str = "space";

pub const DEFAULT_RECORDING_MAX_CHUNKS: usize = 48;
pub const DEFAULT_SHEET_MAX_CHUNKS: usize = 16;

/// Every indexable source kind in the Universal Context Fabric.
pub const ALL_SOURCE_KINDS: [&str; 9] = [
    KIND_PAGE,
    KIND_MEMORY,
    KIND_CHAT,
    KIND_LIBRARY,
    KIND_RECORDING,
    KIND_MAIL,
    KIND_CALENDAR,
    KIND_ANNOTATION,
    KIND_SHEET,
];

/// Whether `kind` is one of the 9 Context Fabric source kinds.
pub fn valid_source_kind(kind: &str) -> bool {
    ALL_SOURCE_KINDS.contains(&kind)
}

/// Whether `kind` can anchor `GET /api/v1/search/related`.
pub fn valid_related_anchor_kind(kind: &str) -> bool {
    kind == KIND_SPACE || valid_source_kind(kind)
}

/// Per-user Auto-RAG recall toggles combined with live index counts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceSettingView {
    pub source_kind: String,
    pub label: String,
    pub description: String,
    pub enabled: bool,
    pub local_only: bool,
    pub excluded_folders: Vec<String>,
    pub docs: usize,
    pub chunks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Updates one source kind's recall privacy rule.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SourceSettingInput {
    pub source_kind: String,
    pub enabled: bool,
    pub local_only: bool,
    #[serde(default)]
    pub excluded_folders: Vec<String>,
}

/// Runs unified semantic + lexical search across any subset of source kinds.
///
/// A narrow adapter implements `vesper-comms`' `SemanticSearcher` port on top
/// of this: it maps that port's `SemanticSearchQuery` onto these fields and
/// each [`Match`] onto its `SemanticMatch`.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceSearchQuery {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub query: String,
    pub kinds: Vec<String>,
    pub include_agent: bool,
    pub is_local_model: bool,
    pub respect_settings: bool,
    pub limit: usize,
}

fn source_meta(kind: &str) -> (&'static str, &'static str) {
    match kind {
        KIND_PAGE => (
            "Knowledge Pages",
            "Wiki notes, daily journals, and permanent docs",
        ),
        KIND_MEMORY => (
            "Memories",
            "Private facts, preferences, and Living Memory insights",
        ),
        KIND_CHAT => (
            "Past Chats",
            "Previous non-temporary conversation transcripts",
        ),
        KIND_LIBRARY => (
            "Library Files",
            "Uploaded PDFs, documents, links, and diagrams",
        ),
        KIND_RECORDING => (
            "Meeting Recordings",
            "Local transcripts, timestamps, summaries, and action items",
        ),
        KIND_MAIL => (
            "Mail Threads",
            "Sanitized mail triage digests and thread snippets (untrusted-tagged)",
        ),
        KIND_CALENDAR => (
            "Calendar Events",
            "Upcoming and past meetings, attendees, and event notes",
        ),
        KIND_ANNOTATION => (
            "Reader Highlights",
            "Deep Reader quotes, margin notes, and bookmarks",
        ),
        KIND_SHEET => (
            "Native Sheets",
            "Spreadsheet workbooks, tabs, headers, and cell summaries",
        ),
        _ => ("", ""),
    }
}

impl Service {
    /// All 9 source kinds with merged user overrides and live index stats.
    pub async fn list_source_settings(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Vec<SourceSettingView>, AppError> {
        let rows = store::list_semantic_source_settings(&self.pool, ws, user).await?;
        let by_kind: HashMap<&str, &SemanticSourceSetting> =
            rows.iter().map(|r| (r.source_kind.as_str(), r)).collect();
        let st = self.status(ws).await?;
        let mut out = Vec::with_capacity(ALL_SOURCE_KINDS.len());
        for kind in ALL_SOURCE_KINDS {
            let (label, description) = source_meta(kind);
            let mut view = SourceSettingView {
                source_kind: kind.to_owned(),
                label: label.to_owned(),
                description: description.to_owned(),
                enabled: true,
                local_only: false,
                excluded_folders: Vec::new(),
                docs: st.docs.get(kind).copied().unwrap_or(0),
                chunks: st.chunks.get(kind).copied().unwrap_or(0),
                updated_at: None,
            };
            if let Some(row) = by_kind.get(kind) {
                view.enabled = row.enabled;
                view.local_only = row.local_only;
                view.excluded_folders.clone_from(&row.excluded_folders);
                view.updated_at = Some(row.updated_at);
            }
            out.push(view);
        }
        Ok(out)
    }

    /// Validates and persists per-source recall privacy settings.
    pub async fn upsert_source_setting(
        &self,
        ws: Uuid,
        user: Uuid,
        input: SourceSettingInput,
    ) -> Result<SourceSettingView, AppError> {
        let kind = input.source_kind.trim().to_owned();
        if !valid_source_kind(&kind) {
            return Err(AppError::invalid(
                "source_kind",
                format!("unsupported source kind {kind:?}"),
            ));
        }
        let mut cleaned: Vec<String> = Vec::with_capacity(input.excluded_folders.len());
        let mut seen: Vec<String> = Vec::new();
        for f in &input.excluded_folders {
            let f = f.trim().trim_matches('/');
            if f.is_empty() || seen.contains(&f.to_lowercase()) {
                continue;
            }
            seen.push(f.to_lowercase());
            cleaned.push(f.to_owned());
        }
        let row = store::upsert_semantic_source_setting(
            &self.pool,
            ws,
            user,
            &kind,
            input.enabled,
            input.local_only,
            &cleaned,
        )
        .await?;
        // A failed count only blanks the doc/chunk numbers of the response.
        let st = self.status(ws).await.ok();
        let (label, description) = source_meta(&kind);
        Ok(SourceSettingView {
            docs: st
                .as_ref()
                .and_then(|s| s.docs.get(&kind))
                .copied()
                .unwrap_or(0),
            chunks: st
                .as_ref()
                .and_then(|s| s.chunks.get(&kind))
                .copied()
                .unwrap_or(0),
            source_kind: kind,
            label: label.to_owned(),
            description: description.to_owned(),
            enabled: row.enabled,
            local_only: row.local_only,
            excluded_folders: row.excluded_folders,
            updated_at: Some(row.updated_at),
        })
    }

    /// The user's per-kind settings by kind; empty when they can't be read.
    pub(crate) async fn load_source_settings_map(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> HashMap<String, SemanticSourceSetting> {
        match store::list_semantic_source_settings(&self.pool, ws, user).await {
            Ok(rows) => rows
                .into_iter()
                .map(|r| (r.source_kind.clone(), r))
                .collect(),
            Err(_) => HashMap::new(),
        }
    }

    /// Queues embeddings for recordings, mail, calendar events, reader
    /// annotations, and sheets (Go `indexFabricSources`).
    pub(crate) async fn index_fabric_sources(&self, pass: &mut IndexPass) -> Result<(), AppError> {
        let ws = pass.ws;

        // 5. Meeting Recordings (summary + action items + timestamped transcript chunks).
        if !pass.budget_hit() {
            for r in store::list_semantic_source_recordings(&self.pool, ws).await? {
                if pass.budget_hit() {
                    break;
                }
                let mut title = r.title.trim().to_owned();
                if title.is_empty() {
                    title = format!("Meeting {}", r.started_at.format("%Y-%m-%d %H:%M"));
                }
                let body = build_recording_index_text(&r);
                if body.trim().is_empty() {
                    continue;
                }
                let mut chunks =
                    chunk_markdown(&title, &body, DEFAULT_CHUNK_CHARS, DEFAULT_CHUNK_OVERLAP);
                chunks.truncate(DEFAULT_RECORDING_MAX_CHUNKS);
                if chunks.is_empty() {
                    chunks = vec![Chunk {
                        index: 0,
                        text: format!("{title}\n{body}"),
                        snippet: clip_snippet(&body, 220),
                    }];
                }
                let sub_path =
                    format_recording_meta(r.started_at, r.duration_ms, &r.knowledge_page_path);
                let meta = DocMeta {
                    kind: KIND_RECORDING,
                    id: r.id,
                    owner: Some(r.user_id),
                    audience: "",
                    space_id: r.space_id,
                    title: &title,
                    path: &sub_path,
                    updated: r.updated_at,
                };
                pass.enqueue_chunks(self, &meta, &chunks).await;
            }
        }

        // 6. Mail triage log digests & thread snippets.
        if !pass.budget_hit() {
            for m in store::list_semantic_source_mail(&self.pool, ws).await? {
                if pass.budget_hit() {
                    break;
                }
                let mut sender = m.from_name.trim().to_owned();
                if !sender.is_empty() && !m.from_email.is_empty() {
                    sender = format!("{sender} <{}>", m.from_email);
                } else if !m.from_email.is_empty() {
                    sender.clone_from(&m.from_email);
                }
                let mut title = m.subject.trim().to_owned();
                if title.is_empty() {
                    title = format!("Email from {sender}");
                }
                let mut parts: Vec<String> = vec![title.clone()];
                if !sender.is_empty() {
                    parts.push(format!("From: {sender}"));
                }
                let folder = if m.target_folder.is_empty() {
                    m.source_folder.clone()
                } else {
                    m.target_folder.clone()
                };
                if !folder.is_empty() {
                    parts.push(format!("Folder: {folder}"));
                }
                if !m.reason.is_empty() {
                    parts.push(format!("Triage: {}", m.reason));
                }
                if !m.snippet.is_empty() {
                    parts.push(m.snippet.clone());
                }
                let full = parts.join("\n").trim().to_owned();
                if full.is_empty() {
                    continue;
                }
                let mut snippet = clip_snippet(m.snippet.trim(), 220);
                if snippet.is_empty() {
                    snippet = clip_snippet(format!("{sender} — {}", m.reason).trim(), 220);
                }
                let mut path_label = folder;
                if !sender.is_empty() {
                    if path_label.is_empty() {
                        path_label = sender;
                    } else {
                        path_label = format!("{path_label} · {sender}");
                    }
                }
                let meta = DocMeta {
                    kind: KIND_MAIL,
                    id: m.id,
                    owner: Some(m.user_id),
                    audience: "",
                    space_id: None,
                    title: &title,
                    path: &path_label,
                    updated: m.created_at,
                };
                pass.enqueue_chunks(
                    self,
                    &meta,
                    &[Chunk {
                        index: 0,
                        text: full,
                        snippet,
                    }],
                )
                .await;
            }
        }

        // 7. Calendar events (title, attendees, location, notes).
        if !pass.budget_hit() {
            for ev in store::list_semantic_source_calendar_events(&self.pool, ws).await? {
                if pass.budget_hit() {
                    break;
                }
                let title = ev.title.trim().to_owned();
                if title.is_empty() {
                    continue;
                }
                let attendees = format_calendar_attendees(&ev.attendees_json);
                let when = format_calendar_when(ev.start_at, ev.end_at, ev.all_day);
                let mut parts: Vec<String> = vec![title.clone()];
                if !when.is_empty() {
                    parts.push(format!("When: {when}"));
                }
                if !ev.calendar_name.is_empty() {
                    parts.push(format!("Calendar: {}", ev.calendar_name));
                }
                if !ev.location.is_empty() {
                    parts.push(format!("Location: {}", ev.location));
                }
                if !attendees.is_empty() {
                    parts.push(format!("Attendees: {attendees}"));
                }
                if !ev.notes.is_empty() {
                    parts.push(ev.notes.clone());
                }
                let full = parts.join("\n").trim().to_owned();
                let snippet = clip_snippet(
                    non_empty_slice(&[&when, &attendees, &ev.notes])
                        .join(" · ")
                        .trim(),
                    220,
                );
                let path_label = non_empty_slice(&[&ev.calendar_name, &when])
                    .join(" · ")
                    .trim()
                    .to_owned();
                let meta = DocMeta {
                    kind: KIND_CALENDAR,
                    id: ev.id,
                    owner: Some(ev.user_id),
                    audience: "",
                    space_id: None,
                    title: &title,
                    path: &path_label,
                    updated: ev.updated_at,
                };
                pass.enqueue_chunks(
                    self,
                    &meta,
                    &[Chunk {
                        index: 0,
                        text: full,
                        snippet,
                    }],
                )
                .await;
            }
        }

        // 8. Deep Reader highlights & margin annotations.
        if !pass.budget_hit() {
            for a in store::list_semantic_source_annotations(&self.pool, ws).await? {
                if pass.budget_hit() {
                    break;
                }
                let mut title = a.source_title.trim().to_owned();
                if title.is_empty() {
                    title = "Reader highlight".to_owned();
                }
                let loc = format_annotation_locator(&a.locator);
                let mut parts: Vec<String> = vec![title.clone()];
                if !loc.is_empty() {
                    parts.push(format!("Location: {loc}"));
                }
                if !a.quote.is_empty() {
                    parts.push(format!("> {}", a.quote));
                }
                if !a.note.is_empty() {
                    parts.push(format!("Note: {}", a.note));
                }
                let full = parts.join("\n").trim().to_owned();
                if full.is_empty() {
                    continue;
                }
                let snippet = clip_snippet(
                    non_empty_slice(&[&a.note, &a.quote]).join(" — ").trim(),
                    220,
                );
                let path_label = non_empty_slice(&[&a.source_kind, &loc])
                    .join(" · ")
                    .trim()
                    .to_owned();
                let meta = DocMeta {
                    kind: KIND_ANNOTATION,
                    id: a.id,
                    owner: Some(a.user_id),
                    audience: "",
                    space_id: None,
                    title: &title,
                    path: &path_label,
                    updated: a.updated_at,
                };
                pass.enqueue_chunks(
                    self,
                    &meta,
                    &[Chunk {
                        index: 0,
                        text: full,
                        snippet,
                    }],
                )
                .await;
            }
        }

        // 9. Native Sheet workbooks (title, description, tab names, headers & sample values).
        if !pass.budget_hit() {
            for sw in store::list_semantic_source_sheets(&self.pool, ws).await? {
                if pass.budget_hit() {
                    break;
                }
                let mut title = sw.title.trim().to_owned();
                if title.is_empty() {
                    title = "Untitled Sheet".to_owned();
                }
                let (tab_names, mut body) = summarize_sheet_json(&sw.description, &sw.sheets_json);
                if body.trim().is_empty() {
                    body.clone_from(&title);
                }
                let mut chunks =
                    chunk_markdown(&title, &body, DEFAULT_CHUNK_CHARS, DEFAULT_CHUNK_OVERLAP);
                chunks.truncate(DEFAULT_SHEET_MAX_CHUNKS);
                if chunks.is_empty() {
                    chunks = vec![Chunk {
                        index: 0,
                        text: format!("{title}\n{body}"),
                        snippet: clip_snippet(&body, 220),
                    }];
                }
                let mut path_label = tab_names.join(", ");
                if path_label.is_empty() {
                    path_label = "Sheet".to_owned();
                }
                let meta = DocMeta {
                    kind: KIND_SHEET,
                    id: sw.id,
                    owner: Some(sw.user_id),
                    audience: "",
                    space_id: sw.space_id,
                    title: &title,
                    path: &path_label,
                    updated: sw.updated_at,
                };
                pass.enqueue_chunks(self, &meta, &chunks).await;
            }
        }
        Ok(())
    }

    /// Searches across any combination of the 9 Universal Context Fabric
    /// source kinds, combining dense cosine similarity with lexical
    /// corroboration and strict per-user visibility & source privacy settings.
    pub async fn search_workspace(&self, q: WorkspaceSearchQuery) -> Result<Vec<Match>, AppError> {
        let query = q.query.trim().to_owned();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if q.limit == 0 || q.limit > 50 {
            20
        } else {
            q.limit
        };
        let mut allowed: Vec<&'static str> = Vec::new();
        if q.kinds.is_empty() {
            allowed.extend(ALL_SOURCE_KINDS);
        } else {
            for k in &q.kinds {
                let k = k.trim();
                if let Some(&known) = ALL_SOURCE_KINDS.iter().find(|a| **a == k) {
                    allowed.push(known);
                }
            }
            if allowed.is_empty() {
                return Ok(Vec::new());
            }
        }

        let Some((q_vec, model)) = self.embed_query(&query).await? else {
            return Ok(Vec::new());
        };
        let entries = self.ensure_loaded(q.workspace_id).await?;
        let settings = if q.respect_settings {
            self.load_source_settings_map(q.workspace_id, q.user_id)
                .await
        } else {
            HashMap::new()
        };

        let mem_owner = Owner {
            workspace_id: q.workspace_id,
            user_id: q.user_id,
            persona_id: q.persona_id,
            scope: if q.persona_id.is_some() {
                Scope::Chat
            } else {
                Scope::All
            },
            space_id: q.space_id,
        };

        let cached_idf = self.cached_idf(q.workspace_id);
        let user_id = q.user_id;
        let space_id = q.space_id;
        let include_agent = q.include_agent;
        let respect_settings = q.respect_settings;
        let is_local_model = q.is_local_model;

        let (out, built_idf) = tokio::task::spawn_blocking(move || {
            let (idf, built_idf) = match cached_idf {
                Some(idf) => (idf, None),
                None => {
                    let built = Arc::new(build_corpus_idf(entries.iter().map(|e| e.as_ref())));
                    (built.clone(), Some(built))
                }
            };
            let min_sim = min_search_similarity(&model);
            let (stems, concepts) = query_features(&query);
            let low_query = query.to_lowercase();

            let mut best: HashMap<(&str, Uuid), Match> = HashMap::new();
            for e in &entries {
                if !allowed.contains(&e.source_kind.as_str())
                    || e.model != model
                    || e.dim as usize != q_vec.len()
                {
                    continue;
                }
                if let (Some(want), Some(have)) = (space_id, e.space_id)
                    && want != have
                {
                    continue;
                }
                if !entry_visible_to_user(e, user_id, Some(user_id), include_agent, &mem_owner) {
                    continue;
                }
                if respect_settings && !source_setting_allows(&settings, e, is_local_model) {
                    continue;
                }
                let sim = f64::from(dot_f16(&q_vec, &e.vector_f16));
                let (lex, _) = corroboration_score(
                    &stems,
                    &concepts,
                    &e.title,
                    &e.snippet,
                    Some(idf.as_ref()),
                );
                // Allow strong exact title/text hits even on sparse concept vectors.
                let title_match = contains_ignore_case(&e.title, &low_query);
                if sim < min_sim && lex < 0.25 && !title_match {
                    continue;
                }
                let mut combined = sim + 0.22 * lex;
                if title_match {
                    combined += 0.20;
                }
                let k = (e.source_kind.as_str(), e.source_id);
                if best.get(&k).is_none_or(|cur| combined > cur.score) {
                    best.insert(
                        k,
                        Match {
                            kind: e.source_kind.clone(),
                            id: e.source_id,
                            title: e.title.clone(),
                            path: e.path.clone(),
                            snippet: e.snippet.clone(),
                            score: combined,
                            memory_type: e.memory_type.clone(),
                            audience: e.audience.clone(),
                            source_updated: e.source_updated,
                        },
                    );
                }
            }

            let mut out: Vec<Match> = best.into_values().collect();
            out.sort_by(|a, b| {
                cmp_f64(b.score, a.score)
                    .then_with(|| b.source_updated.cmp(&a.source_updated))
                    .then_with(|| a.id.cmp(&b.id))
            });
            out.truncate(limit);
            (out, built_idf)
        })
        .await
        .map_err(AppError::internal)?;

        if let Some(new_idf) = built_idf {
            self.store_idf(q.workspace_id, new_idf);
        }
        Ok(out)
    }

    /// A normalized centroid vector for a Space built from its chats,
    /// memories, recordings, and sheets so Space views surface Related
    /// Context.
    pub(crate) async fn build_space_anchor_vector(
        &self,
        ws: Uuid,
        user: Uuid,
        space: Uuid,
        model: &str,
        entries: &[Entry],
    ) -> (Vec<f32>, usize) {
        let mut anchor: Vec<f32> = Vec::new();
        let mut count = 0usize;
        for e in entries {
            if e.model != model || e.space_id != Some(space) {
                continue;
            }
            if e.owner_user_id.is_some_and(|o| o != user) && e.audience != "shared" {
                continue;
            }
            let v = decode_vector(&e.vector_f16);
            if v.is_empty() {
                continue;
            }
            if anchor.is_empty() {
                anchor = vec![0.0; v.len()];
            }
            if v.len() == anchor.len() {
                for (a, x) in anchor.iter_mut().zip(&v) {
                    *a += x;
                }
                count += 1;
            }
        }
        if count > 0 {
            return (normalize(&anchor), count);
        }
        // Fallback: embed the Space name & instructions on demand when it has
        // no indexed items yet.
        if let Ok(Some((name, instructions))) =
            store::get_chat_space_seed(&self.pool, space, ws, user).await
        {
            let seed = format!("{name}\n{instructions}").trim().to_owned();
            if !seed.is_empty()
                && let Ok(Some((vec, _))) = self.embed_query(&seed).await
            {
                return (vec, 1);
            }
        }
        (Vec::new(), 0)
    }
}

/// Whether the user's source setting for `e`'s kind lets it be recalled.
pub(crate) fn source_setting_allows(
    settings: &HashMap<String, SemanticSourceSetting>,
    e: &SemanticEmbedding,
    is_local_model: bool,
) -> bool {
    let Some(st) = settings.get(&e.source_kind) else {
        return true;
    };
    if !st.enabled {
        return false;
    }
    if st.local_only && !is_local_model {
        return false;
    }
    if !st.excluded_folders.is_empty() && folder_matches_excluded(&e.path, &st.excluded_folders) {
        return false;
    }
    true
}

fn folder_matches_excluded(path: &str, excluded: &[String]) -> bool {
    if path.is_empty() || excluded.is_empty() {
        return false;
    }
    let low_path = path.trim().trim_start_matches('/').to_lowercase();
    excluded.iter().any(|ex| {
        let low_ex = ex.trim().trim_matches('/').to_lowercase();
        !low_ex.is_empty()
            && (low_path == low_ex
                || low_path.starts_with(&format!("{low_ex}/"))
                || low_path.starts_with(&format!("{low_ex} "))
                || low_path.starts_with(&format!("{low_ex}·")))
    })
}

/// Whether `e` may be shown to `user` under the per-kind ownership rules.
pub(crate) fn entry_visible_to_user(
    e: &SemanticEmbedding,
    user: Uuid,
    viewer: Option<Uuid>,
    include_agent: bool,
    mem_owner: &Owner,
) -> bool {
    match e.source_kind.as_str() {
        KIND_PAGE => page_visible(e, viewer, include_agent),
        KIND_MEMORY => memory_visible(e, mem_owner, "", None),
        KIND_CHAT | KIND_LIBRARY | KIND_RECORDING | KIND_MAIL | KIND_CALENDAR | KIND_ANNOTATION
        | KIND_SHEET => e.owner_user_id == Some(user),
        _ => false,
    }
}

// --- Formatting helpers for the 5 Context Fabric source kinds ---

#[derive(Deserialize, Default)]
struct ActionItem {
    #[serde(default)]
    text: String,
    #[serde(default)]
    owner: String,
}

#[derive(Deserialize, Default)]
struct Segment {
    #[serde(default)]
    start_ms: i64,
    #[serde(default)]
    speaker: String,
    #[serde(default)]
    text: String,
}

fn build_recording_index_text(r: &SourceRecording) -> String {
    let mut b = String::new();
    let summary = r.summary_md.trim();
    if !summary.is_empty() {
        b.push_str("## Summary\n");
        b.push_str(summary);
        b.push_str("\n\n");
    }
    if let Ok(items) = serde_json::from_value::<Vec<ActionItem>>(r.action_items_json.clone())
        && !items.is_empty()
    {
        b.push_str("## Action Items\n");
        for it in &items {
            if it.text.trim().is_empty() {
                continue;
            }
            b.push_str("- ");
            if !it.owner.is_empty() {
                b.push_str(&it.owner);
                b.push_str(": ");
            }
            b.push_str(&it.text);
            b.push('\n');
        }
        b.push('\n');
    }
    // Prefer timestamped segments so retrieved chunks carry exact timestamps.
    let segs = serde_json::from_value::<Vec<Segment>>(r.segments_json.clone()).unwrap_or_default();
    if !segs.is_empty() {
        b.push_str("## Transcript\n");
        for seg in &segs {
            let txt = seg.text.trim();
            if txt.is_empty() {
                continue;
            }
            let ts = format_ms_clock(seg.start_ms);
            if seg.speaker.is_empty() {
                b.push_str(&format!("[{ts}] {txt}\n"));
            } else {
                b.push_str(&format!("[{ts}] {}: {txt}\n", seg.speaker));
            }
        }
    } else if !r.transcript_text.trim().is_empty() {
        b.push_str("## Transcript\n");
        b.push_str(r.transcript_text.trim());
        b.push('\n');
    }
    b
}

fn format_ms_clock(ms: i64) -> String {
    let sec = ms.max(0) / 1000;
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

/// Whether `t` is Go's zero `time.Time` (0001-01-01 UTC).
fn is_go_zero(t: DateTime<Utc>) -> bool {
    t.timestamp() == -62_135_596_800 && t.timestamp_subsec_nanos() == 0
}

fn format_recording_meta(started: DateTime<Utc>, duration_ms: i64, knowledge_path: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !is_go_zero(started) {
        parts.push(started.format("%b %-d, %H:%M").to_string());
    }
    if duration_ms > 0 {
        parts.push(format!("{}m", (duration_ms / 60_000).max(1)));
    }
    if !knowledge_path.is_empty() {
        parts.push(knowledge_path.to_owned());
    }
    parts.join(" · ")
}

fn format_calendar_attendees(raw: &Value) -> String {
    #[derive(Deserialize, Default)]
    struct Attendee {
        #[serde(default)]
        name: String,
        #[serde(default)]
        email: String,
    }
    let Ok(list) = serde_json::from_value::<Vec<Attendee>>(raw.clone()) else {
        return String::new();
    };
    let mut names: Vec<String> = Vec::new();
    for a in &list {
        if names.len() >= 8 {
            break;
        }
        if !a.name.trim().is_empty() {
            names.push(a.name.trim().to_owned());
        } else if !a.email.trim().is_empty() {
            names.push(a.email.trim().to_owned());
        }
    }
    names.join(", ")
}

fn format_calendar_when(start: DateTime<Utc>, end: DateTime<Utc>, all_day: bool) -> String {
    if is_go_zero(start) {
        return String::new();
    }
    if all_day {
        return format!("{} (all day)", start.format("%Y-%m-%d"));
    }
    if !is_go_zero(end)
        && end.format("%Y-%m-%d").to_string() == start.format("%Y-%m-%d").to_string()
    {
        return format!(
            "{} {}–{}",
            start.format("%Y-%m-%d"),
            start.format("%H:%M"),
            end.format("%H:%M")
        );
    }
    start.format("%Y-%m-%d %H:%M").to_string()
}

/// Formats a decoded JSON value the way Go's `fmt.Sprint` formats the value
/// `encoding/json` decodes it into (`float64`, `string`, `bool`, slices, maps).
fn go_sprint(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
            Some(f) => format!("{f}"),
            None => n.to_string(),
        },
        Value::String(s) => s.clone(),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(go_sprint).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(o) => {
            let sorted: BTreeMap<&String, &Value> = o.iter().collect();
            format!(
                "map[{}]",
                sorted
                    .iter()
                    .map(|(k, v)| format!("{k}:{}", go_sprint(v)))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
    }
}

fn format_annotation_locator(raw: &Value) -> String {
    let Some(loc) = raw.as_object() else {
        return String::new();
    };
    if let Some(page) = loc.get("page") {
        return format!("p.{}", go_sprint(page));
    }
    if let Some(f) = loc.get("timestamp_sec").and_then(Value::as_f64) {
        return format_ms_clock((f * 1000.0) as i64);
    }
    match loc.get("heading").and_then(Value::as_str) {
        Some(h) if !h.is_empty() => h.to_owned(),
        _ => String::new(),
    }
}

#[derive(Deserialize, Default)]
struct SheetCell {
    #[serde(default)]
    raw: String,
    #[serde(default)]
    value: String,
}

#[derive(Deserialize, Default)]
struct SheetTab {
    #[serde(default)]
    name: String,
    #[serde(default)]
    cells: BTreeMap<String, SheetCell>,
    #[serde(default)]
    rows: Vec<Vec<Value>>,
}

fn summarize_sheet_json(desc: &str, raw: &Value) -> (Vec<String>, String) {
    let mut b = String::new();
    let mut tab_names: Vec<String> = Vec::new();
    if !desc.trim().is_empty() {
        b.push_str(desc.trim());
        b.push_str("\n\n");
    }
    if let Ok(tabs) = serde_json::from_value::<Vec<SheetTab>>(raw.clone()) {
        for tab in &tabs {
            if !tab.name.is_empty() {
                tab_names.push(tab.name.clone());
                b.push_str(&format!("## {}\n", tab.name));
            }
            // Include cell values up to a reasonable per-tab cap.
            if !tab.cells.is_empty() {
                let mut written = 0;
                for (k, cell) in &tab.cells {
                    if written >= 120 {
                        break;
                    }
                    let mut val = cell.value.trim();
                    if val.is_empty() {
                        val = cell.raw.trim();
                    }
                    if val.is_empty() {
                        continue;
                    }
                    b.push_str(&format!("{k}: {val}\n"));
                    written += 1;
                }
            } else if !tab.rows.is_empty() {
                for row in tab.rows.iter().take(40) {
                    let cols: Vec<String> = row
                        .iter()
                        .filter(|c| !c.is_null())
                        .map(|c| go_sprint(c).trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !cols.is_empty() {
                        b.push_str(&cols.join(" | "));
                        b.push('\n');
                    }
                }
            }
            b.push('\n');
        }
    }
    (tab_names, b)
}

fn non_empty_slice<'a>(items: &[&'a str]) -> Vec<&'a str> {
    items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Case-insensitive substring match avoiding heap allocations on ASCII inputs.
/// `needle_lower` must already be lowercased.
pub(crate) fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let n = needle_lower.as_bytes();
        let h = haystack.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::embedder::LocalConceptEmbedder;
    use crate::semantic::test_support::setup;

    #[test]
    fn contains_ignore_case_ascii_and_unicode_parity() {
        let cases = [
            // ASCII cases
            ("Kubernetes Telemetry Runbook", ""),
            ("Kubernetes Telemetry Runbook", "kubernetes"),
            ("Kubernetes Telemetry Runbook", "telemetry"),
            ("Kubernetes Telemetry Runbook", "runbook"),
            (
                "Kubernetes Telemetry Runbook",
                "KUBERNETES TELEMETRY RUNBOOK",
            ),
            ("Short", "much longer needle"),
            ("OAuth Passkey", "webauthn"),
            ("", "abc"),
            ("", ""),
            // Unicode cases
            ("Café Résumé Notes", "café"),
            ("Café Résumé Notes", "RÉSUMÉ"),
            ("ÜBER Architecture", "über"),
            ("Große Straße Guide", "straße"),
            ("İstanbul Deployment", "istanbul"),
            ("日本語テスト文書", "テスト"),
            ("🚀 Launch Checklist", "launch"),
        ];
        for (haystack, needle) in cases {
            let needle_lower = needle.to_lowercase();
            let expected = haystack.to_lowercase().contains(&needle_lower);
            let actual = contains_ignore_case(haystack, &needle_lower);
            assert_eq!(
                actual, expected,
                "mismatch for haystack={haystack:?} needle={needle:?}"
            );
        }
    }

    #[tokio::test]
    async fn search_workspace_spawn_blocking_preserves_ranking_and_caches_idf() {
        let Some(fx) = setup().await else { return };
        let (ws, me) = (fx.ws, fx.me);

        let title_hit = fx
            .page(
                me,
                "Infra/Raft Consensus",
                "Raft Consensus Protocol",
                "Leader election and log replication across distributed nodes.",
                "private",
            )
            .await;
        let body_hit = fx
            .page(
                me,
                "Infra/Storage Notes",
                "Distributed Storage Overview",
                "Uses raft consensus for metadata quorum replication.",
                "private",
            )
            .await;

        let sem = Service::new(fx.pool().clone(), Some(Arc::new(LocalConceptEmbedder)));
        sem.index_workspace(ws, 0).await.expect("index");
        assert!(sem.cached_idf(ws).is_none());

        let matches = sem
            .search_workspace(WorkspaceSearchQuery {
                workspace_id: ws,
                user_id: me,
                query: "Raft Consensus".into(),
                limit: 10,
                ..WorkspaceSearchQuery::default()
            })
            .await
            .expect("search_workspace");

        assert!(
            matches.len() >= 2,
            "expected both pages in matches, got {matches:?}"
        );
        assert_eq!(
            matches[0].id, title_hit,
            "exact title match must rank first, got {matches:?}"
        );
        assert!(
            matches.iter().any(|m| m.id == body_hit),
            "expected body match {body_hit} in results, got {matches:?}"
        );
        assert!(
            sem.cached_idf(ws).is_some(),
            "search_workspace should store newly built CorpusIdf in cache"
        );
    }
}
