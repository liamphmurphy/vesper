//! Live Meeting Co-Pilot context surfacing, scratchpad notes, fused Markdown
//! export, and deterministic commitment extraction.
//! Ported from `server/internal/recordings/copilot.go`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{MeetingRecording, Reminder};

use super::ports::{
    CreateReminderInput, KIND_CALENDAR, KIND_MAIL, KIND_PAGE, KIND_RECORDING, ReminderFilter,
    SemanticMatch, SemanticSearchQuery, WikiSave, WikiSaveMode,
};
use super::service::{
    ActionItem, CopilotHint, MeetingAttendee, RECORDING_COLUMNS, Recording, Service, build_snippet,
    escape_like, floor_char_boundary, format_duration_human, format_timestamp, map_sqlx_err,
    sanitize_note_segment, unique_speakers, yaml_quote,
};

const MAX_PERSISTED_COPILOT_HINTS: usize = 24;
const DEFAULT_COPILOT_LIMIT: usize = 6;
const MAX_COPILOT_LIMIT: usize = 20;

/// Freshly surfaced and persisted Context Fabric hints for a live meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveCopilotResult {
    pub recording_id: Uuid,
    pub query: String,
    pub fresh_hints: Vec<CopilotHint>,
    pub hints: Vec<CopilotHint>,
    pub captured_at: DateTime<Utc>,
}

/// Fused Knowledge page export and any synced reminders.
#[derive(Debug, Clone)]
pub struct FuseExportResult {
    pub recording: Recording,
    pub page_id: Uuid,
    pub path: String,
    pub created: bool,
    pub reminders_created: Vec<Reminder>,
}

/// Deterministically extracted action items and optional reminders.
#[derive(Debug, Clone)]
pub struct ExtractCommitmentsResult {
    pub recording: Recording,
    pub extracted: Vec<ActionItem>,
    pub added_count: usize,
    pub reminders_created: Vec<Reminder>,
}

impl Service {
    /// Replaces or appends to a recording's private Granola-style scratchpad
    /// `notes_md`.
    pub async fn upsert_notes(
        &self,
        ws: Uuid,
        user: Uuid,
        recording_id: Uuid,
        notes_md: &str,
        append_mode: bool,
    ) -> Result<Recording, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let select_sql = format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"
        );
        let cur = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(recording_id)
                .bind(ws)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_err)?,
        );

        let next = if append_mode {
            let existing = cur.notes_md.trim_end_matches('\n');
            let addition = notes_md.trim_start_matches('\n');
            if existing.trim().is_empty() {
                addition.to_owned()
            } else if addition.trim().is_empty() {
                cur.notes_md
            } else {
                format!("{existing}\n\n{addition}")
            }
        } else {
            notes_md.to_owned()
        };

        let update_sql = format!(
            "UPDATE meeting_recordings
             SET notes_md = $4,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(recording_id)
                .bind(ws)
                .bind(user)
                .bind(&next)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?,
        );
        tx.commit().await.map_err(AppError::internal)?;
        Ok(updated)
    }

    /// Queries the Universal Context Fabric plus lightweight SQL lookups on
    /// recent recordings and calendar events, deduplicates against existing
    /// hints, persists up to 24 most relevant hints in `copilot_context_json`,
    /// and returns both fresh and persisted hints.
    pub async fn live_copilot_context(
        &self,
        ws: Uuid,
        user: Uuid,
        recording_id: Uuid,
        query: &str,
        recent_transcript: &str,
        limit: usize,
    ) -> Result<LiveCopilotResult, AppError> {
        let limit = if limit == 0 {
            DEFAULT_COPILOT_LIMIT
        } else {
            limit.min(MAX_COPILOT_LIMIT)
        };
        let rec = self.get(ws, user, recording_id).await?;
        let effective_query = build_copilot_query(&rec, query, recent_transcript);
        let now = Utc::now();
        let mut candidates: Vec<CopilotHint> = Vec::with_capacity(limit * 3);

        // 1. Universal Context Fabric search.
        if let Some(semantic) = &self.semantic
            && !effective_query.is_empty()
            && let Ok(matches) = semantic
                .search_workspace(SemanticSearchQuery {
                    workspace_id: ws,
                    user_id: user,
                    space_id: rec.space_id,
                    query: effective_query.clone(),
                    include_agent: true,
                    respect_settings: true,
                    limit: limit * 2,
                })
                .await
        {
            for m in matches {
                if m.kind == KIND_RECORDING && m.id == rec.id {
                    continue;
                }
                let untrusted = m.kind == KIND_MAIL;
                let citation = format_semantic_citation(&m);
                candidates.push(CopilotHint {
                    id: Uuid::new_v4().to_string(),
                    source_kind: m.kind,
                    source_id: m.id.to_string(),
                    title: m.title.trim().to_owned(),
                    snippet: clip_text(m.snippet.trim(), 260),
                    citation,
                    score: m.score,
                    query: effective_query.clone(),
                    captured_at: now,
                    untrusted,
                });
            }
        }

        // 2. Linked calendar event details/notes.
        if let Some(cal_id) = rec.calendar_event_id
            && let Some(hint) = self
                .lookup_linked_calendar_hint(ws, user, cal_id, &effective_query, now)
                .await
        {
            candidates.push(hint);
        }

        // 3. Lightweight SQL lookups on recent meeting_recordings and calendar_events.
        if !effective_query.is_empty() {
            candidates.extend(
                self.lookup_recent_recording_hints(ws, user, rec.id, &effective_query, now, 4)
                    .await,
            );
            candidates.extend(
                self.lookup_matching_calendar_hints(
                    ws,
                    user,
                    rec.calendar_event_id,
                    &effective_query,
                    now,
                    4,
                )
                .await,
            );
        }

        // Deduplicate fresh candidates by (source_kind, source_id), keeping highest score.
        let mut best_candidate: HashMap<(String, String), CopilotHint> = HashMap::new();
        for h in candidates {
            if h.source_kind.is_empty() || h.source_id.is_empty() || h.title.is_empty() {
                continue;
            }
            let key = (h.source_kind.clone(), h.source_id.clone());
            match best_candidate.get(&key) {
                Some(cur) if cur.score >= h.score => {}
                _ => {
                    best_candidate.insert(key, h);
                }
            }
        }

        let mut existing_by_key: HashMap<(String, String), CopilotHint> = HashMap::new();
        for h in &rec.copilot_context {
            existing_by_key.insert((h.source_kind.clone(), h.source_id.clone()), h.clone());
        }

        let mut fresh: Vec<CopilotHint> = Vec::with_capacity(best_candidate.len());
        let mut merged_map = existing_by_key.clone();
        for (k, mut h) in best_candidate {
            if let Some(prev) = existing_by_key.get(&k) {
                if h.score >= prev.score {
                    h.id = prev.id.clone();
                    merged_map.insert(k, h);
                }
                continue;
            }
            fresh.push(h.clone());
            merged_map.insert(k, h);
        }

        let sort_hints = |list: &mut [CopilotHint]| {
            list.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| b.captured_at.cmp(&a.captured_at))
            });
        };

        sort_hints(&mut fresh);
        fresh.truncate(limit);

        let mut merged: Vec<CopilotHint> = merged_map.into_values().collect();
        sort_hints(&mut merged);
        merged.truncate(MAX_PERSISTED_COPILOT_HINTS);

        let raw_json = serde_json::to_value(&merged).map_err(AppError::internal)?;
        sqlx::query(
            "UPDATE meeting_recordings
             SET copilot_context_json = $4,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(recording_id)
        .bind(ws)
        .bind(user)
        .bind(raw_json)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(LiveCopilotResult {
            recording_id: rec.id,
            query: effective_query,
            fresh_hints: fresh,
            hints: merged,
            captured_at: now,
        })
    }

    async fn lookup_linked_calendar_hint(
        &self,
        ws: Uuid,
        user: Uuid,
        event_id: Uuid,
        query: &str,
        now: DateTime<Utc>,
    ) -> Option<CopilotHint> {
        #[derive(sqlx::FromRow)]
        struct CalRow {
            title: String,
            notes: String,
            location: String,
            calendar_name: String,
            start_at: DateTime<Utc>,
            attendees_json: serde_json::Value,
        }
        let row = sqlx::query_as::<_, CalRow>(
            "SELECT title, notes, location, calendar_name, start_at, attendees_json
             FROM calendar_events
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(event_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .ok()??;

        let atts: Vec<MeetingAttendee> =
            serde_json::from_value(row.attendees_json).unwrap_or_default();
        let att_names: Vec<String> = atts
            .iter()
            .filter_map(|a| {
                if !a.name.trim().is_empty() {
                    Some(a.name.trim().to_owned())
                } else if !a.email.trim().is_empty() {
                    Some(a.email.trim().to_owned())
                } else {
                    None
                }
            })
            .collect();

        let mut parts: Vec<String> = Vec::new();
        parts.push(row.start_at.format("%b %-d %H:%M UTC").to_string());
        if !row.location.trim().is_empty() {
            parts.push(row.location.trim().to_owned());
        }
        if !att_names.is_empty() {
            parts.push(format!("Attendees: {}", att_names.join(", ")));
        }
        if !row.notes.trim().is_empty() {
            parts.push(row.notes.trim().to_owned());
        }

        let title = row.title.trim().to_owned();
        let cal = row.calendar_name.trim();
        let citation = if cal.is_empty() {
            format!("Calendar: {title}")
        } else {
            format!("Calendar: {title} ({cal})")
        };

        Some(CopilotHint {
            id: Uuid::new_v4().to_string(),
            source_kind: KIND_CALENDAR.to_owned(),
            source_id: event_id.to_string(),
            title,
            snippet: clip_text(&parts.join(" · "), 260),
            citation,
            score: 0.98,
            query: query.to_owned(),
            captured_at: now,
            untrusted: false,
        })
    }

    async fn lookup_recent_recording_hints(
        &self,
        ws: Uuid,
        user: Uuid,
        exclude_id: Uuid,
        query: &str,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Vec<CopilotHint> {
        let keywords = extract_search_keywords(query, 4);
        let like = if let Some(first) = keywords.first() {
            format!("%{}%", escape_like(first))
        } else {
            format!("%{}%", escape_like(query))
        };
        let fts_query = if keywords.is_empty() {
            query.to_owned()
        } else {
            keywords.join(" OR ")
        };

        // Ranked candidates from the search index; a failed search leaves the
        // substring match below to carry the hints.
        let ranked: Vec<Uuid> = {
            let want = usize::try_from(limit).unwrap_or(0);
            let req = vesper_search::SearchRequest::new(ws, fts_query.as_str())
                .kinds([vesper_search::Kind::Recording])
                .viewer(user)
                .snippets(false)
                .limit(want.saturating_mul(4).clamp(50, 500));
            vesper_search::search(&self.pool, req)
                .await
                .map(|r| r.hits.into_iter().map(|h| h.id).collect())
                .unwrap_or_default()
        };

        #[derive(sqlx::FromRow)]
        struct RecRow {
            id: Uuid,
            title: String,
            summary_md: String,
            notes_md: String,
            transcript_text: String,
            knowledge_page_path: String,
            started_at: DateTime<Utc>,
        }
        let Ok(rows) = sqlx::query_as::<_, RecRow>(
            "SELECT id, title, summary_md, notes_md, transcript_text, knowledge_page_path, started_at
             FROM meeting_recordings
             WHERE workspace_id = $1
               AND user_id = $2
               AND id <> $3
               AND (
                 id = ANY($4::uuid[])
                 OR title ILIKE $5 ESCAPE '\\'
                 OR summary_md ILIKE $5 ESCAPE '\\'
                 OR notes_md ILIKE $5 ESCAPE '\\'
                 OR transcript_text ILIKE $5 ESCAPE '\\'
               )
             ORDER BY started_at DESC
             LIMIT $6",
        )
        .bind(ws)
        .bind(user)
        .bind(exclude_id)
        .bind(&ranked)
        .bind(&like)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        else {
            return Vec::new();
        };

        rows.into_iter()
            .map(|r| {
                let body = if !r.summary_md.trim().is_empty() {
                    r.summary_md.trim()
                } else if !r.notes_md.trim().is_empty() {
                    r.notes_md.trim()
                } else {
                    r.transcript_text.trim()
                };
                let snippet = build_snippet(body, query);
                let snippet = if snippet.is_empty() {
                    r.title.clone()
                } else {
                    snippet
                };
                let citation = if !r.knowledge_page_path.is_empty() {
                    format!("[[{}]]", r.knowledge_page_path)
                } else {
                    format!(
                        "Recording: {} ({})",
                        r.title,
                        r.started_at.format("%Y-%m-%d")
                    )
                };
                CopilotHint {
                    id: Uuid::new_v4().to_string(),
                    source_kind: KIND_RECORDING.to_owned(),
                    source_id: r.id.to_string(),
                    title: r.title.trim().to_owned(),
                    snippet: clip_text(&snippet, 260),
                    citation,
                    score: 0.76,
                    query: query.to_owned(),
                    captured_at: now,
                    untrusted: false,
                }
            })
            .collect()
    }

    async fn lookup_matching_calendar_hints(
        &self,
        ws: Uuid,
        user: Uuid,
        exclude_event_id: Option<Uuid>,
        query: &str,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Vec<CopilotHint> {
        let keywords = extract_search_keywords(query, 3);
        let term = keywords.first().map_or(query, String::as_str);
        let like = format!("%{}%", escape_like(term));

        #[derive(sqlx::FromRow)]
        struct CalRow {
            id: Uuid,
            title: String,
            notes: String,
            location: String,
            calendar_name: String,
            start_at: DateTime<Utc>,
        }
        let Ok(rows) = sqlx::query_as::<_, CalRow>(
            "SELECT id, title, notes, location, calendar_name, start_at
             FROM calendar_events
             WHERE workspace_id = $1
               AND user_id = $2
               AND ($3::uuid IS NULL OR id <> $3)
               AND (title ILIKE $4 ESCAPE '\\' OR notes ILIKE $4 ESCAPE '\\' OR location ILIKE $4 ESCAPE '\\')
             ORDER BY start_at DESC
             LIMIT $5",
        )
        .bind(ws)
        .bind(user)
        .bind(exclude_event_id)
        .bind(&like)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        else {
            return Vec::new();
        };

        rows.into_iter()
            .map(|r| {
                let mut parts = vec![r.start_at.format("%b %-d %H:%M UTC").to_string()];
                if !r.location.trim().is_empty() {
                    parts.push(r.location.trim().to_owned());
                }
                if !r.notes.trim().is_empty() {
                    parts.push(r.notes.trim().to_owned());
                }
                let title = r.title.trim().to_owned();
                let cal = r.calendar_name.trim();
                let citation = if cal.is_empty() {
                    format!("Calendar: {title}")
                } else {
                    format!("Calendar: {title} ({cal})")
                };
                CopilotHint {
                    id: Uuid::new_v4().to_string(),
                    source_kind: KIND_CALENDAR.to_owned(),
                    source_id: r.id.to_string(),
                    title,
                    snippet: clip_text(&parts.join(" · "), 260),
                    citation,
                    score: 0.72,
                    query: query.to_owned(),
                    captured_at: now,
                    untrusted: false,
                }
            })
            .collect()
    }

    /// Writes a fused Knowledge page combining private notes, summary, action
    /// items, Context Fabric citations, and diarized transcript, and optionally
    /// syncs unchecked action items into Calendar Reminders.
    pub async fn fuse_and_export_to_knowledge(
        &self,
        ws: Uuid,
        user: Uuid,
        recording_id: Uuid,
        target_path: &str,
        sync_reminders: bool,
    ) -> Result<FuseExportResult, AppError> {
        let wiki = self
            .wiki
            .as_ref()
            .ok_or_else(|| AppError::internal("wiki service not configured"))?;
        let rec = self.get(ws, user, recording_id).await?;

        let clean_target = target_path.trim().trim_matches('/');
        let date_prefix = rec.started_at.format("%Y-%m-%d");
        let default_page_name = format!("{date_prefix} {}", sanitize_note_segment(&rec.title));

        let path = if !clean_target.is_empty() && clean_target.contains('/') {
            clean_target.to_owned()
        } else if !clean_target.is_empty() {
            format!("{clean_target}/{default_page_name}")
        } else if !rec.knowledge_page_path.is_empty() {
            rec.knowledge_page_path.clone()
        } else {
            format!("Meetings/{default_page_name}")
        };

        let md = format_fused_markdown(&rec);
        let res = wiki
            .save_as_user(
                ws,
                user,
                WikiSave {
                    path: path.clone(),
                    title: Some(rec.title.clone()),
                    body: md,
                    mode: WikiSaveMode::Replace,
                    note: "Fused export from Meeting Co-Pilot".to_owned(),
                },
            )
            .await?;

        let saved_path = res
            .path
            .as_deref()
            .filter(|p| !p.is_empty())
            .unwrap_or(&path)
            .to_owned();

        let sql = format!(
            "UPDATE meeting_recordings
             SET knowledge_page_path = $4,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(recording_id)
                .bind(ws)
                .bind(user)
                .bind(&saved_path)
                .fetch_one(&self.pool)
                .await
                .map_err(AppError::internal)?,
        );

        let reminders_created = if sync_reminders {
            self.sync_action_items_to_reminders(ws, user, &updated, &updated.action_items)
                .await?
        } else {
            Vec::new()
        };

        Ok(FuseExportResult {
            recording: updated,
            page_id: res.note_id,
            path: saved_path,
            created: res.created,
            reminders_created,
        })
    }

    /// Deterministically scans `notes_md` and transcript segments for
    /// commitments and follow-ups, deduplicates and merges them into
    /// `action_items_json`, and optionally creates Calendar Reminders.
    pub async fn extract_commitments(
        &self,
        ws: Uuid,
        user: Uuid,
        recording_id: Uuid,
        create_reminders: bool,
    ) -> Result<ExtractCommitmentsResult, AppError> {
        let rec = self.get(ws, user, recording_id).await?;
        let candidates = extract_commitment_candidates(&rec);

        let mut existing_keys: HashSet<String> = HashSet::new();
        let mut merged = Vec::with_capacity(rec.action_items.len() + candidates.len());
        for it in &rec.action_items {
            merged.push(it.clone());
            existing_keys.insert(normalize_action_key(&it.text));
        }

        let mut added = Vec::new();
        for mut cand in candidates {
            let key = normalize_action_key(&cand.text);
            if key.is_empty() || !existing_keys.insert(key) {
                continue;
            }
            cand.id = Uuid::new_v4().to_string();
            merged.push(cand.clone());
            added.push(cand);
        }

        let updated = if !added.is_empty() {
            let action_json = serde_json::to_value(&merged).map_err(AppError::internal)?;
            let sql = format!(
                "UPDATE meeting_recordings
                 SET action_items_json = $4,
                     updated_at = now()
                 WHERE id = $1 AND workspace_id = $2 AND user_id = $3
                 RETURNING {RECORDING_COLUMNS}"
            );
            Recording::from(
                sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(recording_id)
                    .bind(ws)
                    .bind(user)
                    .bind(action_json)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(AppError::internal)?,
            )
        } else {
            rec
        };

        let reminders_created = if create_reminders && !added.is_empty() {
            self.sync_action_items_to_reminders(ws, user, &updated, &added)
                .await?
        } else {
            Vec::new()
        };

        let added_count = added.len();
        Ok(ExtractCommitmentsResult {
            recording: updated,
            extracted: added,
            added_count,
            reminders_created,
        })
    }

    async fn sync_action_items_to_reminders(
        &self,
        ws: Uuid,
        user: Uuid,
        rec: &Recording,
        items: &[ActionItem],
    ) -> Result<Vec<Reminder>, AppError> {
        let Some(cal) = &self.calendar else {
            return Ok(Vec::new());
        };
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let existing = cal
            .list_reminders(
                ws,
                user,
                ReminderFilter {
                    completed: Some(false),
                    list_name: "Meetings".to_owned(),
                    limit: 200,
                },
            )
            .await
            .unwrap_or_default();
        let mut existing_titles: HashSet<String> = existing
            .iter()
            .map(|r| normalize_action_key(&r.title))
            .collect();

        let mut created = Vec::new();
        for item in items {
            if item.done {
                continue;
            }
            let title = item.text.trim();
            if title.is_empty() {
                continue;
            }
            let key = normalize_action_key(title);
            if !existing_titles.insert(key) {
                continue;
            }
            let mut notes = format!("From meeting: {}", rec.title);
            if !item.owner.trim().is_empty() {
                let _ = write!(notes, " (owner: {})", item.owner.trim());
            }
            let rem = cal
                .create_reminder(
                    ws,
                    user,
                    CreateReminderInput {
                        list_name: "Meetings".to_owned(),
                        title: title.to_owned(),
                        notes,
                        priority: 5,
                    },
                )
                .await?;
            created.push(rem);
        }
        Ok(created)
    }
}

fn build_copilot_query(rec: &Recording, query: &str, recent_transcript: &str) -> String {
    if !query.trim().is_empty() {
        let collapsed: String = query.split_whitespace().collect::<Vec<_>>().join(" ");
        return clip_text(&collapsed, 400);
    }
    let mut parts: Vec<String> = Vec::new();
    if !recent_transcript.trim().is_empty() {
        parts.push(tail_text(recent_transcript, 280));
    } else if !rec.segments.is_empty() {
        let start = rec.segments.len().saturating_sub(4);
        let seg_parts: Vec<&str> = rec.segments[start..]
            .iter()
            .map(|s| s.text.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !seg_parts.is_empty() {
            parts.push(tail_text(&seg_parts.join(" "), 280));
        }
    } else if !rec.transcript_text.trim().is_empty() {
        parts.push(tail_text(&rec.transcript_text, 280));
    }
    if !rec.title.trim().is_empty() && !rec.title.trim().eq_ignore_ascii_case("Untitled Recording")
    {
        parts.push(rec.title.trim().to_owned());
    }
    if !rec.notes_md.trim().is_empty() {
        parts.push(tail_text(&rec.notes_md, 200));
    }
    let joined = parts.join(" ");
    let collapsed: String = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    clip_text(&collapsed, 400)
}

fn format_semantic_citation(m: &SemanticMatch) -> String {
    let title = m.title.trim();
    let path = m.path.trim();
    match m.kind.as_str() {
        KIND_PAGE => {
            if !path.is_empty() {
                format!("[[{path}]]")
            } else {
                format!("[[{title}]]")
            }
        }
        KIND_RECORDING => {
            if !path.is_empty() {
                format!("Recording: {title} ({path})")
            } else {
                format!("Recording: {title}")
            }
        }
        KIND_MAIL => {
            if !path.is_empty() {
                format!("Mail: {title} ({path})")
            } else {
                format!("Mail: {title}")
            }
        }
        KIND_CALENDAR => {
            if !path.is_empty() {
                format!("Calendar: {title} ({path})")
            } else {
                format!("Calendar: {title}")
            }
        }
        other => {
            let mut chars = other.chars();
            let label = match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            };
            if !path.is_empty() {
                format!("{label}: {title} ({path})")
            } else {
                format!("{label}: {title}")
            }
        }
    }
}

/// Renders a [`Recording`] into a rich Knowledge Markdown document fusing
/// metadata, private scratchpad notes, structured summary, action items,
/// Context Fabric citations, and diarized timestamped transcript.
pub fn format_fused_markdown(rec: &Recording) -> String {
    let speakers = unique_speakers(&rec.segments);
    let mut b = String::new();

    b.push_str("---\n");
    let _ = writeln!(b, "title: {}", yaml_quote(&rec.title));
    let _ = writeln!(b, "date: {}", rec.started_at.format("%Y-%m-%d"));
    let _ = writeln!(
        b,
        "started_at: {}",
        rec.started_at
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    let _ = writeln!(
        b,
        "duration: {}",
        yaml_quote(&format_duration_human(rec.duration_ms))
    );
    let _ = writeln!(b, "source: {}", rec.source_kind);
    if !rec.diarization_status.is_empty() {
        let _ = writeln!(b, "diarization_status: {}", rec.diarization_status);
    }
    if !speakers.is_empty() {
        b.push_str("speakers:\n");
        for sp in &speakers {
            let _ = writeln!(b, "  - {}", yaml_quote(sp));
        }
    } else {
        b.push_str("speakers: []\n");
    }
    if !rec.attendees.is_empty() {
        b.push_str("attendees:\n");
        for att in &rec.attendees {
            let name = att.name.trim();
            let email = att.email.trim();
            let label = if !name.is_empty() && !email.is_empty() {
                format!("{name} <{email}>")
            } else if !name.is_empty() {
                name.to_owned()
            } else {
                email.to_owned()
            };
            if !label.is_empty() {
                let _ = writeln!(b, "  - {}", yaml_quote(&label));
            }
        }
    }
    let _ = writeln!(b, "recording_id: {}", rec.id);
    b.push_str("---\n\n");

    let _ = writeln!(b, "# {}\n", rec.title);

    let mut meta_parts = vec![
        format!("**Date:** {}", rec.started_at.format("%Y-%m-%d %H:%M UTC")),
        format!("**Duration:** {}", format_duration_human(rec.duration_ms)),
    ];
    if !rec.attendees.is_empty() {
        let names: Vec<&str> = rec
            .attendees
            .iter()
            .filter_map(|a| {
                if !a.name.trim().is_empty() {
                    Some(a.name.trim())
                } else if !a.email.trim().is_empty() {
                    Some(a.email.trim())
                } else {
                    None
                }
            })
            .collect();
        if !names.is_empty() {
            meta_parts.push(format!("**Attendees:** {}", names.join(", ")));
        }
    }
    if !speakers.is_empty() {
        meta_parts.push(format!("**Speakers:** {}", speakers.join(", ")));
    }
    b.push_str(&meta_parts.join(" · "));
    b.push('\n');

    if !rec.notes_md.trim().is_empty() {
        b.push_str("\n## Private Notes\n\n");
        b.push_str(rec.notes_md.trim());
        b.push('\n');
    }

    if !rec.summary_md.trim().is_empty() {
        b.push_str("\n## Summary\n\n");
        b.push_str(rec.summary_md.trim());
        b.push('\n');
    }

    if !rec.action_items.is_empty() {
        b.push_str("\n## Action Items\n\n");
        for item in &rec.action_items {
            let box_mark = if item.done { "[x]" } else { "[ ]" };
            let _ = write!(b, "- {box_mark} {}", item.text.trim());
            if !item.owner.trim().is_empty() {
                let _ = write!(b, " — *{}*", item.owner.trim());
            }
            b.push('\n');
        }
    }

    if !rec.copilot_context.is_empty() {
        b.push_str("\n## Referenced Context\n\n");
        for hint in &rec.copilot_context {
            let cite = if !hint.citation.trim().is_empty() {
                hint.citation.trim().to_owned()
            } else if hint.source_kind == KIND_PAGE {
                format!("[[{}]]", hint.title.trim())
            } else {
                format!("**{}** ({})", hint.title.trim(), hint.source_kind)
            };
            let tag = if hint.untrusted {
                " *(untrusted external content)*"
            } else {
                ""
            };
            if !hint.snippet.trim().is_empty() {
                let _ = writeln!(b, "- {cite}{tag} — {}", hint.snippet.trim());
            } else {
                let _ = writeln!(b, "- {cite}{tag}");
            }
        }
    }

    b.push_str("\n## Transcript\n\n");
    if !rec.segments.is_empty() {
        for seg in &rec.segments {
            let speaker = match seg.speaker.trim() {
                "" => "Speaker",
                s => s,
            };
            let _ = writeln!(
                b,
                "- **[{}] {}:** {}",
                format_timestamp(seg.start_ms),
                speaker,
                seg.text.trim()
            );
        }
    } else if !rec.transcript_text.trim().is_empty() {
        b.push_str(rec.transcript_text.trim());
        b.push('\n');
    } else {
        b.push_str("_No transcript captured yet._\n");
    }

    b
}

#[allow(clippy::expect_used)]
static RE_CHECKBOX_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[-*]\s*\[\s*\]\s+(.+)$").expect("re"));
#[allow(clippy::expect_used)]
static RE_PREFIXED_ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:[-*]\s*)?(?:todo|action(?:\s+item)?|follow[\s-]?up)\s*:\s*(.+)$")
        .expect("re")
});
#[allow(clippy::expect_used)]
static RE_AT_MENTION_ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:[-*]\s*)?@([A-Za-z][A-Za-z0-9_.-]{0,40})\s+(?:will|to|should|needs?\s+to)\s+(.+)$",
    )
    .expect("re")
});
#[allow(clippy::expect_used)]
static RE_SENTENCE_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?;\n]+").expect("re"));

const TRANSCRIPT_COMMITMENT_CUES: &[&str] = &[
    "i'll ",
    "i will ",
    "we'll ",
    "we will ",
    "we should ",
    "we need to ",
    "let's make sure ",
    "action item",
    "follow up",
    "follow-up",
    "by friday",
    "by monday",
    "by tuesday",
    "by wednesday",
    "by thursday",
    "by tomorrow",
    "by eod",
    "by end of day",
];

fn extract_commitment_candidates(rec: &Recording) -> Vec<ActionItem> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<ActionItem> = Vec::new();
    let mut add = |text: &str, owner: &str| {
        let clean = text.trim_end_matches([' ', '.', ';', ',']).trim();
        if clean.len() < 4 {
            return;
        }
        let key = normalize_action_key(clean);
        if key.is_empty() || !seen.insert(key) {
            return;
        }
        out.push(ActionItem {
            id: String::new(),
            text: clean.to_owned(),
            owner: owner.trim().to_owned(),
            done: false,
        });
    };

    // 1. Scan private scratchpad notes_md.
    for raw_line in rec.notes_md.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(caps) = RE_CHECKBOX_LINE.captures(line)
            && let Some(m) = caps.get(1)
        {
            let (text, owner) = split_leading_owner(m.as_str());
            add(&text, &owner);
            continue;
        }
        if let Some(caps) = RE_PREFIXED_ACTION.captures(line)
            && let Some(m) = caps.get(1)
        {
            let (text, owner) = split_leading_owner(m.as_str());
            add(&text, &owner);
            continue;
        }
        if let Some(caps) = RE_AT_MENTION_ACTION.captures(line)
            && let (Some(who), Some(what)) = (caps.get(1), caps.get(2))
        {
            add(what.as_str(), who.as_str());
            continue;
        }
    }

    // 2. Scan diarized transcript segments (or fallback to transcript_text).
    if !rec.segments.is_empty() {
        for seg in &rec.segments {
            let owner = if seg.speaker.trim().eq_ignore_ascii_case("Speaker") {
                ""
            } else {
                seg.speaker.trim()
            };
            for sentence in RE_SENTENCE_SPLIT.split(&seg.text) {
                let s = sentence.trim();
                if s.is_empty() {
                    continue;
                }
                if let Some(caps) = RE_AT_MENTION_ACTION.captures(s)
                    && let (Some(who), Some(what)) = (caps.get(1), caps.get(2))
                {
                    add(what.as_str(), who.as_str());
                    continue;
                }
                if matches_commitment_cue(s) {
                    add(s, owner);
                }
            }
        }
    } else if !rec.transcript_text.trim().is_empty() {
        for sentence in RE_SENTENCE_SPLIT.split(&rec.transcript_text) {
            let s = sentence.trim();
            if !s.is_empty() && matches_commitment_cue(s) {
                add(s, "");
            }
        }
    }

    out
}

fn matches_commitment_cue(sentence: &str) -> bool {
    let lower = sentence.trim().to_ascii_lowercase();
    TRANSCRIPT_COMMITMENT_CUES
        .iter()
        .any(|cue| lower.contains(cue))
}

fn split_leading_owner(raw: &str) -> (String, String) {
    let s = raw.trim();
    if let Some(caps) = RE_AT_MENTION_ACTION.captures(s)
        && let (Some(who), Some(what)) = (caps.get(1), caps.get(2))
    {
        return (
            what.as_str().trim().to_owned(),
            who.as_str().trim().to_owned(),
        );
    }
    if let Some(rest_after_at) = s.strip_prefix('@')
        && let Some(idx) = rest_after_at.find([' ', ':'])
        && idx > 0
    {
        let owner = rest_after_at[..idx].trim();
        let rest = rest_after_at[idx..].trim_start_matches(':').trim();
        if !rest.is_empty() {
            return (rest.to_owned(), owner.to_owned());
        }
    }
    (s.to_owned(), String::new())
}

fn normalize_action_key(s: &str) -> String {
    let lower = s.trim().to_ascii_lowercase();
    let collapsed: String = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_matches(['.', ',', ';', ':', '!', '?'])
        .to_owned()
}

fn tail_text(s: &str, max_chars: usize) -> String {
    let s = s.trim();
    if s.len() <= max_chars {
        return s.to_owned();
    }
    let mut start = s.len() - max_chars;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].trim().to_owned()
}

fn clip_text(s: &str, max_chars: usize) -> String {
    let s = s.trim();
    if s.len() <= max_chars {
        return s.to_owned();
    }
    let end = floor_char_boundary(s, max_chars.saturating_sub(1));
    format!("{}…", s[..end].trim())
}

const COPILOT_STOP_WORDS: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "have", "will", "what", "when", "where",
    "about", "into", "your", "their", "there", "they", "were", "been", "just", "like", "also",
    "some", "more", "very", "need", "should", "would", "could",
];

fn extract_search_keywords(query: &str, max_terms: usize) -> Vec<String> {
    let cleaned: String = query
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for w in cleaned.split_whitespace() {
        if w.len() < 3 || COPILOT_STOP_WORDS.contains(&w) || !seen.insert(w.to_owned()) {
            continue;
        }
        out.push(w.to_owned());
        if out.len() >= max_terms {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;
    use tokio::io::AsyncReadExt;
    use vesper_core::blob;
    use vesper_db::models::Reminder;

    use super::*;
    use crate::recordings::diarization::{
        MatchSpeakersInput, SpeakerClusterInput, UpsertVoiceprintInput, cosine_similarity,
    };
    use crate::recordings::ports::{
        CreateReminderInput, ReminderFilter, ReminderSyncer, SemanticMatch, SemanticSearchQuery,
        SemanticSearcher, WikiExporter, WikiSave, WikiSaveResult,
    };
    use crate::recordings::service::{
        CreateInput, DIARIZATION_LIVE, DIARIZATION_MANUAL, DIARIZATION_MATCHED, ListFilter,
        SOURCE_MEETING, SOURCE_VOICE_MEMO, STATUS_READY, STATUS_RECORDING, SpeakerRename,
        TranscriptSegment, UpdateInput, format_markdown, format_timestamp, normalize_audio_mime,
    };

    struct FakeWiki {
        saved: Mutex<Vec<WikiSave>>,
    }

    impl WikiExporter for FakeWiki {
        fn save_as_user<'a>(
            &'a self,
            _ws: Uuid,
            _user: Uuid,
            save: WikiSave,
        ) -> BoxFuture<'a, Result<WikiSaveResult, AppError>> {
            let path = save.path.clone();
            self.saved.lock().unwrap().push(save);
            Box::pin(async move {
                Ok(WikiSaveResult {
                    note_id: Uuid::now_v7(),
                    path: Some(path),
                    created: true,
                })
            })
        }
    }

    struct FakeSemantic {
        matches: Vec<SemanticMatch>,
    }

    impl SemanticSearcher for FakeSemantic {
        fn search_workspace<'a>(
            &'a self,
            _query: SemanticSearchQuery,
        ) -> BoxFuture<'a, Result<Vec<SemanticMatch>, AppError>> {
            let matches = self.matches.clone();
            Box::pin(async move { Ok(matches) })
        }
    }

    struct FakeCalendar {
        reminders: Mutex<Vec<Reminder>>,
    }

    impl ReminderSyncer for FakeCalendar {
        fn list_reminders<'a>(
            &'a self,
            _ws: Uuid,
            _user: Uuid,
            _filter: ReminderFilter,
        ) -> BoxFuture<'a, Result<Vec<Reminder>, AppError>> {
            let list = self.reminders.lock().unwrap().clone();
            Box::pin(async move { Ok(list) })
        }

        fn create_reminder<'a>(
            &'a self,
            ws: Uuid,
            user: Uuid,
            input: CreateReminderInput,
        ) -> BoxFuture<'a, Result<Reminder, AppError>> {
            let now = Utc::now();
            let rem = Reminder {
                id: Uuid::now_v7(),
                workspace_id: ws,
                user_id: user,
                source_id: None,
                external_id: String::new(),
                list_name: input.list_name,
                title: input.title,
                notes: input.notes,
                due_at: None,
                priority: input.priority,
                completed: false,
                completed_at: None,
                created_at: now,
                updated_at: now,
            };
            self.reminders.lock().unwrap().push(rem.clone());
            Box::pin(async move { Ok(rem) })
        }
    }

    async fn setup_db() -> Option<(vesper_db::testdb::TestDb, Uuid, Uuid)> {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("testdb: {e}"),
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("$test-hash".to_owned())
        })
        .await
        .expect("seed");
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("user exists");
        Some((db, user.workspace_id, user.id))
    }

    #[test]
    fn helpers_and_formatting() {
        assert_eq!(format_timestamp(0), "00:00");
        assert_eq!(format_timestamp(65_000), "01:05");
        assert_eq!(
            normalize_audio_mime("audio/mp4; codecs=mp4a.40.2").unwrap(),
            ("audio/mp4", ".m4a")
        );
        assert!(normalize_audio_mime("video/mp4").is_err());
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
    }

    #[tokio::test]
    async fn crud_segments_audio_search_and_export() {
        let Some((db, ws, user_id)) = setup_db().await else {
            return;
        };
        let blob_dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            blob_dir.path(),
            vec!["artifacts".to_owned()],
        ));
        blobs.ensure_buckets().await.expect("ensure buckets");
        let fake_wiki = Arc::new(FakeWiki {
            saved: Mutex::new(Vec::new()),
        });
        let svc = Service {
            pool: db.pool.clone(),
            blobs: Some(blobs),
            bucket: "artifacts".to_owned(),
            wiki: Some(fake_wiki.clone()),
            semantic: None,
            calendar: None,
            on_recording_ready: None,
        };

        let cal_id = Uuid::now_v7();
        let rec = svc
            .create(
                ws,
                user_id,
                CreateInput {
                    title: "Q4 Roadmap Sync".into(),
                    source_kind: SOURCE_MEETING.into(),
                    has_system_audio: true,
                    calendar_event_id: Some(cal_id),
                    ..Default::default()
                },
            )
            .await
            .expect("create");
        assert_eq!(rec.status, STATUS_RECORDING);
        assert_eq!(rec.calendar_event_id, Some(cal_id));

        // Isolation check.
        assert!(matches!(
            svc.get(ws, Uuid::now_v7(), rec.id).await,
            Err(AppError::NotFound)
        ));

        let memo = svc
            .create(
                ws,
                user_id,
                CreateInput {
                    title: "Walk Idea".into(),
                    source_kind: SOURCE_VOICE_MEMO.into(),
                    ..Default::default()
                },
            )
            .await
            .expect("create memo");

        let all = svc
            .list(ws, user_id, &ListFilter::default())
            .await
            .expect("list");
        assert_eq!(all.len(), 2);
        let memos = svc
            .list(
                ws,
                user_id,
                &ListFilter {
                    source_kind: SOURCE_VOICE_MEMO.into(),
                    ..Default::default()
                },
            )
            .await
            .expect("list memos");
        assert_eq!(memos.len(), 1);
        assert_eq!(memos[0].id, memo.id);

        // Append segments and speaker rename.
        let rec = svc
            .append_segments(
                ws,
                user_id,
                rec.id,
                &[
                    TranscriptSegment {
                        id: "s2".into(),
                        start_ms: 15_000,
                        end_ms: 22_000,
                        speaker: "Speaker 2".into(),
                        text: "Telemetry looks solid.".into(),
                    },
                    TranscriptSegment {
                        id: "s1".into(),
                        start_ms: 2_000,
                        end_ms: 10_000,
                        speaker: "Speaker 1".into(),
                        text: "Let's ship the local recorder.".into(),
                    },
                ],
                false,
            )
            .await
            .expect("append segments");
        assert_eq!(rec.duration_ms, 22_000);
        assert_eq!(rec.segments[0].id, "s1");
        assert!(rec.transcript_text.contains("[00:02] Speaker 1:"));

        let rec = svc
            .update(
                ws,
                user_id,
                rec.id,
                UpdateInput {
                    status: Some(STATUS_READY.into()),
                    speaker_rename: Some(SpeakerRename {
                        from: "Speaker 1".into(),
                        to: "Alice".into(),
                    }),
                    ..Default::default()
                },
            )
            .await
            .expect("update");
        assert_eq!(rec.status, STATUS_READY);
        assert!(rec.transcript_text.contains("[00:02] Alice:"));

        // Audio put + open.
        let payload = b"fake-m4a-audio-bytes";
        let rec = svc
            .put_audio(ws, user_id, rec.id, "audio/mp4", &payload[..], 1024)
            .await
            .expect("put audio");
        assert_eq!(rec.audio_size, payload.len() as i64);
        let mut stream = svc
            .open_audio(ws, user_id, rec.id)
            .await
            .expect("open audio");
        let mut got_audio = Vec::new();
        stream.body.read_to_end(&mut got_audio).await.expect("read");
        assert_eq!(got_audio, payload);

        // Transcript search.
        let hits = svc
            .search_transcripts(ws, user_id, "Telemetry", 10)
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].recording_id, rec.id);
        assert!(hits[0].segment.is_some());

        // Export to Knowledge.
        let (exported, wiki_res) = svc
            .export_to_knowledge(ws, user_id, rec.id, "Meetings")
            .await
            .expect("export");
        assert!(wiki_res.created);
        assert!(exported.knowledge_page_path.starts_with("Meetings/"));
        assert!(format_markdown(&exported).contains("## Transcript"));
        assert_eq!(fake_wiki.saved.lock().unwrap().len(), 1);

        // Delete.
        svc.delete(ws, user_id, rec.id).await.expect("delete");
        assert!(matches!(
            svc.get(ws, user_id, rec.id).await,
            Err(AppError::NotFound)
        ));

        db.close().await;
    }

    #[tokio::test]
    async fn copilot_notes_context_diarization_commitments_and_fuse_export() {
        let Some((db, ws, user_id)) = setup_db().await else {
            return;
        };
        let fake_wiki = Arc::new(FakeWiki {
            saved: Mutex::new(Vec::new()),
        });
        let fake_sem = Arc::new(FakeSemantic {
            matches: vec![
                SemanticMatch {
                    kind: KIND_PAGE.into(),
                    id: Uuid::now_v7(),
                    title: "Kubernetes Telemetry Architecture".into(),
                    path: "Engineering/Kubernetes Telemetry".into(),
                    snippet: "OpenTelemetry collectors keep cardinality bounded.".into(),
                    score: 0.91,
                },
                SemanticMatch {
                    kind: KIND_MAIL.into(),
                    id: Uuid::now_v7(),
                    title: "Vendor Invoice".into(),
                    path: "Inbox".into(),
                    snippet: "External mail snippet".into(),
                    score: 0.75,
                },
            ],
        });
        let fake_cal = Arc::new(FakeCalendar {
            reminders: Mutex::new(Vec::new()),
        });

        let svc = Service {
            pool: db.pool.clone(),
            blobs: None,
            bucket: String::new(),
            wiki: Some(fake_wiki.clone()),
            semantic: Some(fake_sem),
            calendar: Some(fake_cal.clone()),
            on_recording_ready: None,
        };

        let rec = svc
            .create(
                ws,
                user_id,
                CreateInput {
                    title: "Granola Scratchpad Sync".into(),
                    notes_md:
                        "- [ ] @Alice send Kubernetes metrics deck\nTODO: review alert thresholds"
                            .into(),
                    attendees: vec![
                        MeetingAttendee {
                            name: "Alice".into(),
                            email: "alice@example.com".into(),
                            status: "accepted".into(),
                        },
                        MeetingAttendee {
                            name: "Bob".into(),
                            email: "bob@example.com".into(),
                            status: "accepted".into(),
                        },
                    ],
                    auto_detected: true,
                    diarization_status: DIARIZATION_LIVE.into(),
                    ..Default::default()
                },
            )
            .await
            .expect("create");

        // Append notes.
        let rec = svc
            .upsert_notes(
                ws,
                user_id,
                rec.id,
                "- Follow up: check Prometheus quota",
                true,
            )
            .await
            .expect("upsert notes");
        assert!(rec.notes_md.contains("check Prometheus quota"));

        // Append segments.
        let rec = svc
            .append_segments(
                ws,
                user_id,
                rec.id,
                &[
                    TranscriptSegment {
                        id: "c1".into(),
                        start_ms: 1_000,
                        end_ms: 5_000,
                        speaker: "Speaker 1".into(),
                        text: "I'll update the Kubernetes dashboards by Friday.".into(),
                    },
                    TranscriptSegment {
                        id: "c2".into(),
                        start_ms: 6_000,
                        end_ms: 10_000,
                        speaker: "Speaker 2".into(),
                        text: "Sounds great.".into(),
                    },
                ],
                false,
            )
            .await
            .expect("append segments");

        // Enroll voiceprint for Alice, then match speakers.
        let vp = svc
            .upsert_voiceprint(
                ws,
                user_id,
                UpsertVoiceprintInput {
                    speaker_name: "Alice".into(),
                    email: "alice@example.com".into(),
                    embedding: vec![1.0, 0.0, 0.0],
                },
            )
            .await
            .expect("upsert vp");
        assert_eq!(vp.sample_count, 1);

        let match_res = svc
            .match_speakers(
                ws,
                user_id,
                rec.id,
                MatchSpeakersInput {
                    clusters: vec![
                        SpeakerClusterInput {
                            cluster_label: "Speaker 1".into(),
                            embedding: vec![0.99, 0.05, 0.0],
                            save_voiceprint: true,
                            ..Default::default()
                        },
                        SpeakerClusterInput {
                            cluster_label: "Speaker 2".into(),
                            ..Default::default()
                        },
                    ],
                    attendee_hints: Vec::new(),
                    threshold: 0.78,
                },
            )
            .await
            .expect("match speakers");
        assert_eq!(match_res.recording.diarization_status, DIARIZATION_MATCHED);
        assert_eq!(match_res.matches[0].source, "voiceprint");
        assert_eq!(match_res.matches[0].speaker_name, "Alice");
        assert!(match_res.matches[0].enrolled);
        assert_eq!(match_res.matches[1].source, "attendee");
        assert_eq!(match_res.matches[1].speaker_name, "Bob");
        assert!(match_res.recording.transcript_text.contains("Alice:"));

        // Live Copilot context + dedup.
        let live1 = svc
            .live_copilot_context(ws, user_id, rec.id, "Kubernetes telemetry", "", 6)
            .await
            .expect("live1");
        assert_eq!(live1.fresh_hints.len(), 2);
        assert!(
            live1
                .hints
                .iter()
                .any(|h| h.source_kind == KIND_MAIL && h.untrusted)
        );
        let live2 = svc
            .live_copilot_context(ws, user_id, rec.id, "Kubernetes telemetry", "", 6)
            .await
            .expect("live2");
        assert!(live2.fresh_hints.is_empty());
        assert_eq!(live2.hints.len(), 2);

        // Extract commitments + reminders.
        let ext = svc
            .extract_commitments(ws, user_id, rec.id, true)
            .await
            .expect("extract");
        assert!(ext.added_count >= 3, "extracted = {:?}", ext.extracted);
        assert_eq!(ext.reminders_created.len(), ext.added_count);

        // Fuse and export to Knowledge.
        let fused = svc
            .fuse_and_export_to_knowledge(ws, user_id, rec.id, "", true)
            .await
            .expect("fuse");
        assert!(fused.created);
        assert!(fused.path.starts_with("Meetings/"));
        let saved_body = fake_wiki.saved.lock().unwrap().last().unwrap().body.clone();
        assert!(saved_body.contains("## Private Notes"));
        assert!(saved_body.contains("## Referenced Context"));
        assert!(saved_body.contains("*(untrusted external content)*"));

        // Voiceprint delete + manual diarization update check.
        let _ = svc
            .update(
                ws,
                user_id,
                rec.id,
                UpdateInput {
                    diarization_status: Some(DIARIZATION_MANUAL.into()),
                    ..Default::default()
                },
            )
            .await
            .expect("manual status");
        svc.delete_voiceprint(ws, user_id, vp.id)
            .await
            .expect("delete vp");

        db.close().await;
    }
}
