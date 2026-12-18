//! Meeting recording CRUD, audio blob storage, transcript segment merging,
//! full-text transcript search, and Markdown export.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, Take};
use uuid::Uuid;
use vesper_core::blob::{self, BlobError};
use vesper_core::error::AppError;
use vesper_db::models::MeetingRecording;

use super::ports::{
    ReminderSyncer, SemanticSearcher, WikiExporter, WikiSave, WikiSaveMode, WikiSaveResult,
};

pub const SOURCE_MEETING: &str = "meeting";
pub const SOURCE_VOICE_MEMO: &str = "voice_memo";
pub const SOURCE_SESSION: &str = "session";

pub const STATUS_RECORDING: &str = "recording";
pub const STATUS_TRANSCRIBING: &str = "transcribing";
pub const STATUS_READY: &str = "ready";
pub const STATUS_FAILED: &str = "failed";

pub const DIARIZATION_NONE: &str = "none";
pub const DIARIZATION_LIVE: &str = "live";
pub const DIARIZATION_MATCHED: &str = "matched";
pub const DIARIZATION_MANUAL: &str = "manual";

pub const DEFAULT_MAX_AUDIO_BYTES: u64 = 256 << 20; // 256 MiB

pub(crate) const RECORDING_COLUMNS: &str = "\
    id, workspace_id, user_id, space_id, title, source_kind, status, \
    duration_ms, audio_blob_key, audio_mime, audio_size, has_system_audio, \
    transcript_text, segments_json, summary_md, action_items_json, \
    knowledge_page_path, calendar_event_id, started_at, ended_at, \
    notes_md, copilot_context_json, attendees_json, diarization_status, \
    speaker_map_json, auto_detected, created_at, updated_at, \
    exported_page_id, exported_version_id";

/// Manages meeting recordings, their audio blobs, transcripts, and Knowledge
/// exports.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub blobs: Option<Arc<blob::Store>>,
    pub bucket: String,
    pub wiki: Option<Arc<dyn WikiExporter>>,
    pub semantic: Option<Arc<dyn SemanticSearcher>>,
    pub calendar: Option<Arc<dyn ReminderSyncer>>,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            blobs: None,
            bucket: String::new(),
            wiki: None,
            semantic: None,
            calendar: None,
        }
    }
}

/// Persisted Universal Context Fabric citation surfaced during a live meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopilotHint {
    pub id: String,
    pub source_kind: String,
    pub source_id: String,
    pub title: String,
    pub snippet: String,
    pub citation: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query: String,
    pub captured_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub untrusted: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Calendar or meeting participant bound to a recording.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingAttendee {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
}

/// One timestamped utterance in a recording transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub id: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker: String,
    pub text: String,
}

/// Follow-up item extracted from or attached to a recording.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionItem {
    #[serde(default)]
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    #[serde(default)]
    pub done: bool,
}

/// Stored meeting, voice memo, or session recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub source_kind: String,
    pub status: String,
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio_blob_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio_mime: String,
    pub audio_size: i64,
    pub has_system_audio: bool,
    pub transcript_text: String,
    pub segments: Vec<TranscriptSegment>,
    pub summary_md: String,
    pub action_items: Vec<ActionItem>,
    pub notes_md: String,
    pub copilot_context: Vec<CopilotHint>,
    pub attendees: Vec<MeetingAttendee>,
    pub diarization_status: String,
    pub speaker_map: HashMap<String, String>,
    pub auto_detected: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub knowledge_page_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendar_event_id: Option<Uuid>,
    pub started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<MeetingRecording> for Recording {
    fn from(r: MeetingRecording) -> Self {
        let segments: Vec<TranscriptSegment> =
            serde_json::from_value(r.segments_json).unwrap_or_default();
        let action_items: Vec<ActionItem> =
            serde_json::from_value(r.action_items_json).unwrap_or_default();
        let copilot_context: Vec<CopilotHint> =
            serde_json::from_value(r.copilot_context_json).unwrap_or_default();
        let attendees: Vec<MeetingAttendee> =
            serde_json::from_value(r.attendees_json).unwrap_or_default();
        let speaker_map: HashMap<String, String> =
            serde_json::from_value(r.speaker_map_json).unwrap_or_default();
        let diarization_status = if r.diarization_status.is_empty() {
            DIARIZATION_NONE.to_owned()
        } else {
            r.diarization_status
        };
        Self {
            id: r.id,
            workspace_id: r.workspace_id,
            user_id: r.user_id,
            space_id: r.space_id,
            title: r.title,
            source_kind: r.source_kind,
            status: r.status,
            duration_ms: r.duration_ms,
            audio_blob_key: r.audio_blob_key,
            audio_mime: r.audio_mime,
            audio_size: r.audio_size,
            has_system_audio: r.has_system_audio,
            transcript_text: r.transcript_text,
            segments,
            summary_md: r.summary_md,
            action_items,
            notes_md: r.notes_md,
            copilot_context,
            attendees,
            diarization_status,
            speaker_map,
            auto_detected: r.auto_detected,
            knowledge_page_path: r.knowledge_page_path,
            calendar_event_id: r.calendar_event_id,
            started_at: r.started_at,
            ended_at: r.ended_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// Filter for [`Service::list`].
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub space_id: Option<Uuid>,
    pub source_kind: String,
    pub query: String,
    pub limit: i64,
}

/// Fields for creating a new recording.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub status: String,
    pub space_id: Option<Uuid>,
    #[serde(default)]
    pub has_system_audio: bool,
    pub calendar_event_id: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub notes_md: String,
    #[serde(default)]
    pub attendees: Vec<MeetingAttendee>,
    #[serde(default)]
    pub auto_detected: bool,
    #[serde(default)]
    pub diarization_status: String,
}

/// Renames all segments spoken by `from` to `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerRename {
    pub from: String,
    pub to: String,
}

/// Partial updates for a recording.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateInput {
    pub title: Option<String>,
    pub status: Option<String>,
    pub duration_ms: Option<i64>,
    pub has_system_audio: Option<bool>,
    pub ended_at: Option<DateTime<Utc>>,
    pub summary_md: Option<String>,
    pub notes_md: Option<String>,
    pub action_items: Option<Vec<ActionItem>>,
    pub attendees: Option<Vec<MeetingAttendee>>,
    pub diarization_status: Option<String>,
    pub speaker_rename: Option<SpeakerRename>,
    pub speaker_map: Option<HashMap<String, String>>,
    pub space_id: Option<Uuid>,
    #[serde(default)]
    pub clear_space_id: bool,
    pub calendar_event_id: Option<Uuid>,
    #[serde(default)]
    pub clear_calendar_event_id: bool,
}

/// One transcript/title/summary search result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub recording_id: Uuid,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment: Option<TranscriptSegment>,
}

/// Opened audio stream returned by [`Service::open_audio`].
#[derive(Debug)]
pub struct AudioStream {
    pub body: Take<File>,
    pub content_type: String,
    pub size: u64,
}

pub(crate) fn valid_diarization_status(st: &str) -> bool {
    matches!(
        st,
        DIARIZATION_NONE | DIARIZATION_LIVE | DIARIZATION_MATCHED | DIARIZATION_MANUAL
    )
}

pub(crate) fn valid_source_kind(kind: &str) -> bool {
    matches!(kind, SOURCE_MEETING | SOURCE_VOICE_MEMO | SOURCE_SESSION)
}

pub(crate) fn valid_status(st: &str) -> bool {
    matches!(
        st,
        STATUS_RECORDING | STATUS_TRANSCRIBING | STATUS_READY | STATUS_FAILED
    )
}

pub(crate) fn normalize_attendees(input: &[MeetingAttendee]) -> Vec<MeetingAttendee> {
    let mut out = Vec::with_capacity(input.len());
    let mut seen = HashSet::new();
    for a in input {
        let name = a.name.trim();
        let email = a.email.trim();
        let status = a.status.trim();
        if name.is_empty() && email.is_empty() {
            continue;
        }
        let key = if !email.is_empty() {
            email.to_ascii_lowercase()
        } else {
            name.to_ascii_lowercase()
        };
        if !seen.insert(key) {
            continue;
        }
        out.push(MeetingAttendee {
            name: name.to_owned(),
            email: email.to_owned(),
            status: status.to_owned(),
        });
    }
    out
}

pub(crate) fn map_sqlx_err(err: sqlx::Error) -> AppError {
    match err {
        sqlx::Error::RowNotFound => AppError::NotFound,
        other => AppError::internal(other),
    }
}

impl Service {
    /// Ids of `user`'s recordings the search index ranks for `q`, best first.
    /// Callers re-check them (and their other filters) in SQL.
    async fn ranked_recording_ids(
        &self,
        ws: Uuid,
        user: Uuid,
        q: &str,
        limit: i64,
    ) -> Result<Vec<Uuid>, AppError> {
        let want = usize::try_from(limit).unwrap_or(0);
        let req = vesper_search::SearchRequest::new(ws, q)
            .kinds([vesper_search::Kind::Recording])
            .viewer(user)
            .snippets(false)
            .limit(want.saturating_mul(4).clamp(50, 500));
        let found = vesper_search::search(&self.pool, req)
            .await
            .map_err(AppError::internal)?;
        Ok(found.hits.into_iter().map(|h| h.id).collect())
    }

    /// Returns recordings for `(ws, user)` matching `filter`.
    pub async fn list(
        &self,
        ws: Uuid,
        user: Uuid,
        filter: &ListFilter,
    ) -> Result<Vec<Recording>, AppError> {
        let limit = if filter.limit <= 0 {
            50
        } else {
            filter.limit.min(200)
        };
        if !filter.source_kind.is_empty() && !valid_source_kind(&filter.source_kind) {
            return Err(AppError::invalid(
                "source_kind",
                "must be meeting, voice_memo, or session",
            ));
        }

        let q = filter.query.trim();
        let ranked: Vec<Uuid> = if q.is_empty() {
            Vec::new()
        } else {
            self.ranked_recording_ids(ws, user, q, limit).await?
        };

        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings WHERE workspace_id = "
        ));
        qb.push_bind(ws);
        qb.push(" AND user_id = ");
        qb.push_bind(user);

        if let Some(space_id) = filter.space_id {
            qb.push(" AND space_id = ");
            qb.push_bind(space_id);
        }
        if !filter.source_kind.is_empty() {
            qb.push(" AND source_kind = ");
            qb.push_bind(filter.source_kind.as_str());
        }
        if !q.is_empty() {
            let like = format!("%{}%", escape_like(q));
            qb.push(" AND (id = ANY(");
            qb.push_bind(ranked);
            qb.push(") OR title ILIKE ");
            qb.push_bind(like.clone());
            qb.push(r" ESCAPE '\' OR transcript_text ILIKE ");
            qb.push_bind(like.clone());
            qb.push(r" ESCAPE '\' OR summary_md ILIKE ");
            qb.push_bind(like);
            qb.push(r" ESCAPE '\')");
        }
        qb.push(" ORDER BY started_at DESC, created_at DESC LIMIT ");
        qb.push_bind(limit);

        let rows: Vec<MeetingRecording> = qb
            .build_query_as::<MeetingRecording>()
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(rows.into_iter().map(Recording::from).collect())
    }

    /// Inserts a new recording row.
    pub async fn create(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateInput,
    ) -> Result<Recording, AppError> {
        let title = match input.title.trim() {
            "" => "Untitled Recording".to_owned(),
            s => s.to_owned(),
        };
        let source_kind = match input.source_kind.trim() {
            "" => SOURCE_MEETING,
            s => s,
        };
        if !valid_source_kind(source_kind) {
            return Err(AppError::invalid(
                "source_kind",
                "must be meeting, voice_memo, or session",
            ));
        }
        let status = match input.status.trim() {
            "" => STATUS_RECORDING,
            s => s,
        };
        if !valid_status(status) {
            return Err(AppError::invalid(
                "status",
                "must be recording, transcribing, ready, or failed",
            ));
        }
        let started_at = input.started_at.unwrap_or_else(Utc::now);
        let diarization_status = match input.diarization_status.trim() {
            "" => DIARIZATION_NONE,
            s => s,
        };
        if !valid_diarization_status(diarization_status) {
            return Err(AppError::invalid(
                "diarization_status",
                "must be none, live, matched, or manual",
            ));
        }
        let attendees_json = serde_json::to_value(normalize_attendees(&input.attendees))
            .map_err(AppError::internal)?;

        let sql = format!(
            "INSERT INTO meeting_recordings (
                workspace_id, user_id, space_id, title, source_kind, status,
                has_system_audio, calendar_event_id, started_at,
                notes_md, attendees_json, diarization_status, auto_detected
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
             RETURNING {RECORDING_COLUMNS}"
        );
        let row = sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user)
            .bind(input.space_id)
            .bind(&title)
            .bind(source_kind)
            .bind(status)
            .bind(input.has_system_audio)
            .bind(input.calendar_event_id)
            .bind(started_at)
            .bind(&input.notes_md)
            .bind(attendees_json)
            .bind(diarization_status)
            .bind(input.auto_detected)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(Recording::from(row))
    }

    /// Fetches a single recording owned by `(ws, user)`.
    pub async fn get(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<Recording, AppError> {
        let sql = format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        );
        let row = sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(ws)
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(Recording::from(row))
    }

    /// Applies partial updates to a recording, including optional speaker
    /// renames (which deterministically rebuild `transcript_text`).
    pub async fn update(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: UpdateInput,
    ) -> Result<Recording, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let select_sql = format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"
        );
        let mut cur = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_err)?,
        );

        if let Some(ref title) = input.title {
            let t = title.trim();
            if t.is_empty() {
                return Err(AppError::invalid("title", "cannot be empty"));
            }
            cur.title = t.to_owned();
        }
        if let Some(ref status) = input.status {
            let st = status.trim();
            if !valid_status(st) {
                return Err(AppError::invalid(
                    "status",
                    "must be recording, transcribing, ready, or failed",
                ));
            }
            cur.status = st.to_owned();
        }
        if let Some(dur) = input.duration_ms {
            if dur < 0 {
                return Err(AppError::invalid("duration_ms", "cannot be negative"));
            }
            cur.duration_ms = dur;
        }
        if let Some(has_sys) = input.has_system_audio {
            cur.has_system_audio = has_sys;
        }
        if let Some(ended) = input.ended_at {
            cur.ended_at = Some(ended);
        }
        if let Some(summary) = input.summary_md {
            cur.summary_md = summary;
        }
        if let Some(notes) = input.notes_md {
            cur.notes_md = notes;
        }
        if let Some(ref atts) = input.attendees {
            cur.attendees = normalize_attendees(atts);
        }
        if let Some(ref ds) = input.diarization_status {
            let ds = ds.trim();
            if !valid_diarization_status(ds) {
                return Err(AppError::invalid(
                    "diarization_status",
                    "must be none, live, matched, or manual",
                ));
            }
            cur.diarization_status = ds.to_owned();
        }
        if let Some(items) = input.action_items {
            let mut norm = Vec::with_capacity(items.len());
            for it in items {
                let text = it.text.trim();
                if text.is_empty() {
                    continue;
                }
                let item_id = match it.id.trim() {
                    "" => Uuid::new_v4().to_string(),
                    s => s.to_owned(),
                };
                norm.push(ActionItem {
                    id: item_id,
                    text: text.to_owned(),
                    owner: it.owner.trim().to_owned(),
                    done: it.done,
                });
            }
            cur.action_items = norm;
        }

        let mut renames: HashMap<String, String> = HashMap::new();
        if let Some(ref sr) = input.speaker_rename {
            let from = sr.from.trim();
            let to = sr.to.trim();
            if from.is_empty() || to.is_empty() {
                return Err(AppError::invalid(
                    "speaker_rename",
                    "from and to are required",
                ));
            }
            renames.insert(from.to_owned(), to.to_owned());
        }
        if let Some(ref sm) = input.speaker_map {
            for (from, to) in sm {
                let f = from.trim();
                let t = to.trim();
                if !f.is_empty() && !t.is_empty() {
                    renames.insert(f.to_owned(), t.to_owned());
                }
            }
        }
        if !renames.is_empty() {
            for (f, t) in &renames {
                cur.speaker_map.insert(f.clone(), t.clone());
            }
            let mut changed = false;
            for seg in &mut cur.segments {
                if let Some(next) = renames.get(seg.speaker.trim()) {
                    seg.speaker = next.clone();
                    changed = true;
                }
            }
            if changed {
                cur.transcript_text = format_transcript(&cur.segments);
            }
        } else if input.speaker_map.is_some() && input.speaker_rename.is_none() {
            cur.speaker_map.clear();
        }

        if input.clear_space_id {
            cur.space_id = None;
        } else if let Some(sid) = input.space_id {
            cur.space_id = Some(sid);
        }
        if input.clear_calendar_event_id {
            cur.calendar_event_id = None;
        } else if let Some(cid) = input.calendar_event_id {
            cur.calendar_event_id = Some(cid);
        }

        let seg_json = serde_json::to_value(&cur.segments).map_err(AppError::internal)?;
        let action_json = serde_json::to_value(&cur.action_items).map_err(AppError::internal)?;
        let att_json = serde_json::to_value(&cur.attendees).map_err(AppError::internal)?;
        let map_json = serde_json::to_value(&cur.speaker_map).map_err(AppError::internal)?;

        let update_sql = format!(
            "UPDATE meeting_recordings
             SET title = $4,
                 status = $5,
                 duration_ms = $6,
                 has_system_audio = $7,
                 ended_at = $8,
                 summary_md = $9,
                 action_items_json = $10,
                 segments_json = $11,
                 transcript_text = $12,
                 space_id = $13,
                 calendar_event_id = $14,
                 notes_md = $15,
                 attendees_json = $16,
                 diarization_status = $17,
                 speaker_map_json = $18,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(&cur.title)
                .bind(&cur.status)
                .bind(cur.duration_ms)
                .bind(cur.has_system_audio)
                .bind(cur.ended_at)
                .bind(&cur.summary_md)
                .bind(action_json)
                .bind(seg_json)
                .bind(&cur.transcript_text)
                .bind(cur.space_id)
                .bind(cur.calendar_event_id)
                .bind(&cur.notes_md)
                .bind(att_json)
                .bind(&cur.diarization_status)
                .bind(map_json)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?,
        );
        tx.commit().await.map_err(AppError::internal)?;
        Ok(updated)
    }

    /// Removes a recording and best-effort deletes its audio blob.
    pub async fn delete(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let blob_key: String = sqlx::query_scalar(
            "DELETE FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 \
             RETURNING audio_blob_key",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        if !blob_key.is_empty()
            && let Some(blobs) = &self.blobs
            && !self.bucket.is_empty()
        {
            let _ = blobs.delete(&self.bucket, &blob_key).await;
        }
        Ok(())
    }

    /// Merges (or replaces) transcript segments, sorts them deterministically
    /// by `start_ms`, rebuilds `transcript_text`, and advances `duration_ms` if
    /// any segment extends past it.
    pub async fn append_segments(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        segments: &[TranscriptSegment],
        replace: bool,
    ) -> Result<Recording, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let select_sql = format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"
        );
        let cur = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_err)?,
        );

        let mut merged: Vec<TranscriptSegment> = Vec::new();
        let mut index_by_id: HashMap<String, usize> = HashMap::new();
        if !replace {
            for seg in cur.segments {
                if !seg.id.is_empty() {
                    index_by_id.insert(seg.id.clone(), merged.len());
                }
                merged.push(seg);
            }
        }

        for raw in segments {
            let text = raw.text.trim();
            if text.is_empty() {
                continue;
            }
            let seg_id = match raw.id.trim() {
                "" => Uuid::new_v4().to_string(),
                s => s.to_owned(),
            };
            let start_ms = raw.start_ms.max(0);
            let end_ms = raw.end_ms.max(start_ms);
            let speaker = match raw.speaker.trim() {
                "" => "Speaker".to_owned(),
                s => s.to_owned(),
            };
            let norm = TranscriptSegment {
                id: seg_id.clone(),
                start_ms,
                end_ms,
                speaker,
                text: text.to_owned(),
            };
            if let Some(&idx) = index_by_id.get(&seg_id) {
                merged[idx] = norm;
            } else {
                index_by_id.insert(seg_id, merged.len());
                merged.push(norm);
            }
        }

        merged.sort_by(|a, b| {
            a.start_ms
                .cmp(&b.start_ms)
                .then_with(|| a.end_ms.cmp(&b.end_ms))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut duration_ms = cur.duration_ms;
        for seg in &merged {
            duration_ms = duration_ms.max(seg.end_ms).max(seg.start_ms);
        }

        let transcript = format_transcript(&merged);
        let seg_json = serde_json::to_value(&merged).map_err(AppError::internal)?;

        let update_sql = format!(
            "UPDATE meeting_recordings
             SET segments_json = $4,
                 transcript_text = $5,
                 duration_ms = $6,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(seg_json)
                .bind(&transcript)
                .bind(duration_ms)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?,
        );
        tx.commit().await.map_err(AppError::internal)?;
        Ok(updated)
    }

    /// Validates the MIME type, streams up to `max_bytes` into the blob store
    /// under key `recordings/<ws>/<id><ext>`, and updates the recording's audio
    /// fields.
    pub async fn put_audio<R: AsyncRead + Unpin>(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        raw_mime: &str,
        reader: R,
        max_bytes: u64,
    ) -> Result<Recording, AppError> {
        let blobs = self
            .blobs
            .as_ref()
            .filter(|_| !self.bucket.is_empty())
            .ok_or_else(|| AppError::internal("blob store not configured"))?;
        let max_bytes = if max_bytes == 0 {
            DEFAULT_MAX_AUDIO_BYTES
        } else {
            max_bytes
        };
        let (norm_mime, ext) = normalize_audio_mime(raw_mime)?;
        let cur = self.get(ws, user, id).await?;

        let tmp_path = std::env::temp_dir().join(format!("vesper-recording-{}", Uuid::now_v7()));
        let _guard = TempFileGuard(tmp_path.clone());
        let mut tmp = File::create(&tmp_path).await.map_err(AppError::internal)?;

        let mut limited = reader.take(max_bytes.saturating_add(1));
        let n = tokio::io::copy(&mut limited, &mut tmp)
            .await
            .map_err(AppError::internal)?;
        if n == 0 {
            return Err(AppError::invalid("audio", "audio upload is empty"));
        }
        if n > max_bytes {
            return Err(AppError::invalid(
                "audio",
                format!("audio exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        tmp.flush().await.map_err(AppError::internal)?;
        drop(tmp);

        let mut read_file = File::open(&tmp_path).await.map_err(AppError::internal)?;
        read_file
            .seek(std::io::SeekFrom::Start(0))
            .await
            .map_err(AppError::internal)?;

        let key = format!("recordings/{ws}/{id}{ext}");
        blobs
            .put(&self.bucket, &key, read_file, n, norm_mime)
            .await
            .map_err(AppError::internal)?;

        let n_i64 = i64::try_from(n).map_err(AppError::internal)?;
        let sql = format!(
            "UPDATE meeting_recordings
             SET audio_blob_key = $4,
                 audio_mime = $5,
                 audio_size = $6,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(&key)
                .bind(norm_mime)
                .bind(n_i64)
                .fetch_one(&self.pool)
                .await
                .map_err(AppError::internal)?,
        );

        if !cur.audio_blob_key.is_empty() && cur.audio_blob_key != key {
            let _ = blobs.delete(&self.bucket, &cur.audio_blob_key).await;
        }
        Ok(updated)
    }

    /// Opens a recording's stored audio blob for streaming.
    pub async fn open_audio(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<AudioStream, AppError> {
        let blobs = self
            .blobs
            .as_ref()
            .filter(|_| !self.bucket.is_empty())
            .ok_or_else(|| AppError::internal("blob store not configured"))?;
        let rec = self.get(ws, user, id).await?;
        if rec.audio_blob_key.is_empty() {
            return Err(AppError::NotFound);
        }
        let obj = blobs
            .get(&self.bucket, &rec.audio_blob_key)
            .await
            .map_err(|e| match e {
                BlobError::NotFound => AppError::NotFound,
                other => AppError::internal(other),
            })?;
        let content_type = if !rec.audio_mime.is_empty() {
            rec.audio_mime
        } else {
            obj.content_type
        };
        let size = if obj.content_length > 0 {
            obj.content_length
        } else {
            u64::try_from(rec.audio_size).unwrap_or(0)
        };
        Ok(AudioStream {
            body: obj.body,
            content_type,
            size,
        })
    }

    /// Searches recordings across `title`, `transcript_text`, and `summary_md`,
    /// returning matching snippets and the best matching speaker segment.
    pub async fn search_transcripts(
        &self,
        ws: Uuid,
        user: Uuid,
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchHit>, AppError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if limit <= 0 { 20 } else { limit.min(100) };
        let like = format!("%{}%", escape_like(q));
        let ranked = self.ranked_recording_ids(ws, user, q, limit).await?;

        // Index-ranked recordings first, then substring-only matches.
        let sql = format!(
            "SELECT {RECORDING_COLUMNS}
             FROM meeting_recordings
             WHERE workspace_id = $1
               AND user_id = $2
               AND (
                 id = ANY($3::uuid[])
                 OR title ILIKE $4 ESCAPE '\\'
                 OR transcript_text ILIKE $4 ESCAPE '\\'
                 OR summary_md ILIKE $4 ESCAPE '\\'
               )
             ORDER BY array_position($3::uuid[], id) ASC NULLS LAST,
                      started_at DESC
             LIMIT $5"
        );
        let rows = sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user)
            .bind(&ranked)
            .bind(&like)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;

        let mut hits = Vec::with_capacity(rows.len());
        for row in rows {
            let rec = Recording::from(row);
            let (segment, snippet) = extract_match_snippet(&rec, q);
            hits.push(SearchHit {
                recording_id: rec.id,
                title: rec.title,
                started_at: rec.started_at,
                snippet,
                segment,
            });
        }
        Ok(hits)
    }

    /// Writes or updates a Knowledge page via `self.wiki` and stores
    /// `knowledge_page_path` on the recording.
    pub async fn export_to_knowledge(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        folder: &str,
    ) -> Result<(Recording, WikiSaveResult), AppError> {
        let wiki = self
            .wiki
            .as_ref()
            .ok_or_else(|| AppError::internal("wiki service not configured"))?;
        let rec = self.get(ws, user, id).await?;

        let clean_folder = folder.trim().trim_matches('/');
        let path = if rec.knowledge_page_path.is_empty() || !clean_folder.is_empty() {
            let folder_name = if clean_folder.is_empty() {
                "Meetings"
            } else {
                clean_folder
            };
            let date_prefix = rec.started_at.format("%Y-%m-%d");
            let page_name = format!("{date_prefix} {}", sanitize_note_segment(&rec.title));
            format!("{folder_name}/{page_name}")
        } else {
            rec.knowledge_page_path.clone()
        };

        let md = format_markdown(&rec);
        let res = wiki
            .save_as_user(
                ws,
                user,
                WikiSave {
                    path: path.clone(),
                    title: Some(rec.title.clone()),
                    body: md,
                    mode: self.export_mode(&rec, &path).await?,
                    note: "Exported from meeting recording".to_owned(),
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
             SET knowledge_page_path = $4, exported_page_id=$5, exported_version_id=$6,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(&saved_path)
                .bind(res.note_id)
                .bind(res.version_id)
                .fetch_one(&self.pool)
                .await
                .map_err(AppError::internal)?,
        );
        Ok((updated, res))
    }
}

struct TempFileGuard(std::path::PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Formats milliseconds as `MM:SS`.
pub fn format_timestamp(ms: i64) -> String {
    let total_sec = ms.max(0) / 1000;
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins:02}:{secs:02}")
}

/// Renders segments into deterministic `"[MM:SS] Speaker: text"` lines.
pub fn format_transcript(segments: &[TranscriptSegment]) -> String {
    if segments.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (i, seg) in segments.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let speaker = match seg.speaker.trim() {
            "" => "Speaker",
            s => s,
        };
        let _ = write!(
            out,
            "[{}] {}: {}",
            format_timestamp(seg.start_ms),
            speaker,
            seg.text.trim()
        );
    }
    out
}

/// Strips parameters and validates the audio MIME type, returning
/// `(normalized_mime, canonical_extension)`.
pub fn normalize_audio_mime(raw: &str) -> Result<(&'static str, &'static str), AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid(
            "content_type",
            "audio content type is required",
        ));
    }
    let media_type = trimmed
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match media_type.as_str() {
        "audio/mp4" => Ok(("audio/mp4", ".m4a")),
        "audio/m4a" => Ok(("audio/m4a", ".m4a")),
        "audio/wav" => Ok(("audio/wav", ".wav")),
        "audio/x-wav" => Ok(("audio/x-wav", ".wav")),
        "audio/mpeg" => Ok(("audio/mpeg", ".mp3")),
        "audio/ogg" => Ok(("audio/ogg", ".ogg")),
        "audio/webm" => Ok(("audio/webm", ".webm")),
        "audio/aac" => Ok(("audio/aac", ".aac")),
        _ => Err(AppError::invalid(
            "content_type",
            format!("unsupported audio MIME type \"{raw}\""),
        )),
    }
}

fn extract_match_snippet(rec: &Recording, query: &str) -> (Option<TranscriptSegment>, String) {
    let q_lower = query.trim().to_ascii_lowercase();
    let terms: Vec<&str> = q_lower.split_whitespace().collect();

    // 1. Exact phrase match in a segment.
    for seg in &rec.segments {
        let combined = format!("{}: {}", seg.speaker, seg.text).to_ascii_lowercase();
        if combined.contains(&q_lower) {
            let line = format!(
                "[{}] {}: {}",
                format_timestamp(seg.start_ms),
                seg.speaker,
                seg.text
            );
            return (Some(seg.clone()), build_snippet(&line, &q_lower));
        }
    }

    // 2. Best term-overlap segment match.
    let mut best_idx: Option<usize> = None;
    let mut best_score = 0usize;
    for (i, seg) in rec.segments.iter().enumerate() {
        let combined = format!("{} {}", seg.speaker, seg.text).to_ascii_lowercase();
        let score = terms.iter().filter(|&&t| combined.contains(t)).count();
        if score > best_score {
            best_score = score;
            best_idx = Some(i);
        }
    }
    if let Some(idx) = best_idx {
        let seg = &rec.segments[idx];
        let seg_lower = seg.text.to_ascii_lowercase();
        let needle = if seg_lower.contains(&q_lower) {
            q_lower.as_str()
        } else {
            terms
                .iter()
                .copied()
                .find(|t| seg_lower.contains(t))
                .unwrap_or(q_lower.as_str())
        };
        let line = format!(
            "[{}] {}: {}",
            format_timestamp(seg.start_ms),
            seg.speaker,
            seg.text
        );
        return (Some(seg.clone()), build_snippet(&line, needle));
    }

    // 3. Fall back to summary, transcript_text, or title.
    if !rec.summary_md.is_empty() && contains_any_term(&rec.summary_md, &q_lower, &terms) {
        let needle = first_matching_term(&rec.summary_md, &q_lower, &terms);
        return (None, build_snippet(&rec.summary_md, needle));
    }
    if !rec.transcript_text.is_empty() && contains_any_term(&rec.transcript_text, &q_lower, &terms)
    {
        let needle = first_matching_term(&rec.transcript_text, &q_lower, &terms);
        return (None, build_snippet(&rec.transcript_text, needle));
    }
    (None, rec.title.clone())
}

fn contains_any_term(text: &str, phrase: &str, terms: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains(phrase) || terms.iter().any(|t| lower.contains(t))
}

fn first_matching_term<'a>(text: &str, phrase: &'a str, terms: &[&'a str]) -> &'a str {
    let lower = text.to_ascii_lowercase();
    if lower.contains(phrase) {
        return phrase;
    }
    terms
        .iter()
        .copied()
        .find(|t| lower.contains(t))
        .unwrap_or(phrase)
}

pub(crate) fn build_snippet(text: &str, needle: &str) -> String {
    const MAX_LEN: usize = 200;
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.len() <= MAX_LEN {
        return clean;
    }
    let lower = clean.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let Some(idx) = lower.find(&needle_lower) else {
        let end = floor_char_boundary(&clean, MAX_LEN - 1);
        return format!("{}…", &clean[..end]);
    };
    let mut start = idx.saturating_sub(60);
    let mut end = (start + MAX_LEN).min(clean.len());
    if end == clean.len() {
        start = end.saturating_sub(MAX_LEN);
    }
    start = floor_char_boundary(&clean, start);
    end = floor_char_boundary(&clean, end);
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < clean.len() { "…" } else { "" };
    format!("{prefix}{}{suffix}", clean[start..end].trim())
}

pub(crate) fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub(crate) fn escape_like(s: &str) -> String {
    s.replace('\\', r"\\")
        .replace('%', r"\%")
        .replace('_', r"\_")
}

pub(crate) fn unique_speakers(segments: &[TranscriptSegment]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for seg in segments {
        let sp = seg.speaker.trim();
        if sp.is_empty() || !seen.insert(sp.to_owned()) {
            continue;
        }
        out.push(sp.to_owned());
    }
    out
}

pub(crate) fn format_duration_human(ms: i64) -> String {
    let total_sec = ms.max(0) / 1000;
    let h = total_sec / 3600;
    let m = (total_sec % 3600) / 60;
    let s = total_sec % 60;
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else {
        format!("{m}m {s:02}s")
    }
}

pub(crate) fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

pub(crate) fn sanitize_note_segment(s: &str) -> String {
    let replaced: String = s
        .chars()
        .filter_map(|c| match c {
            '[' | ']' | '#' | '^' => None,
            '|' | '/' | '\\' => Some('-'),
            other => Some(other),
        })
        .collect();
    let clean: String = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() || clean == "." || clean == ".." {
        return "Recording".to_owned();
    }
    if clean.len() > 120 {
        let end = floor_char_boundary(&clean, 120);
        return clean[..end].trim().to_owned();
    }
    clean
}

/// Renders a [`Recording`] into a clean Knowledge Markdown document with YAML
/// frontmatter, Summary, Action Items, and Timestamped Transcript.
pub fn format_markdown(rec: &Recording) -> String {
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
    if !speakers.is_empty() {
        b.push_str("speakers:\n");
        for sp in &speakers {
            let _ = writeln!(b, "  - {}", yaml_quote(sp));
        }
    } else {
        b.push_str("speakers: []\n");
    }
    let _ = writeln!(b, "recording_id: {}", rec.id);
    b.push_str("---\n\n");

    let _ = writeln!(b, "# {}", rec.title);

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

impl Service {
    pub(super) async fn export_mode(
        &self,
        rec: &Recording,
        path: &str,
    ) -> Result<WikiSaveMode, AppError> {
        if path == rec.knowledge_page_path {
            let ids:(Option<Uuid>,Option<Uuid>)=sqlx::query_as("SELECT exported_page_id, exported_version_id FROM meeting_recordings WHERE id=$1 AND workspace_id=$2 AND user_id=$3 AND knowledge_page_path=$4")
                .bind(rec.id).bind(rec.workspace_id).bind(rec.user_id).bind(path).fetch_one(&self.pool).await.map_err(AppError::internal)?;
            if let (Some(page), Some(base)) = ids {
                return Ok(WikiSaveMode::Replace { page, base });
            }
        }
        Ok(WikiSaveMode::Create)
    }
}
