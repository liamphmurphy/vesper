//! Speaker voiceprints and acoustic cluster matching.
//! Ported from `server/internal/recordings/diarization.go`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Postgres;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{MeetingRecording, SpeakerVoiceprint as DbSpeakerVoiceprint};

use super::service::{
    DIARIZATION_MATCHED, MeetingAttendee, RECORDING_COLUMNS, Recording, Service, format_transcript,
    map_sqlx_err, normalize_attendees,
};

/// Minimum cosine similarity required to automatically bind an acoustic speaker
/// cluster to a saved voiceprint.
pub const DEFAULT_VOICEPRINT_MATCH_THRESHOLD: f64 = 0.78;

const VOICEPRINT_COLUMNS: &str = "\
    id, workspace_id, user_id, speaker_name, email, embedding_json, \
    sample_count, created_at, updated_at";

/// Durable user-owned speaker embedding used for local on-device speaker
/// diarization and automatic attendee binding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeakerVoiceprint {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub speaker_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    pub embedding: Vec<f64>,
    pub sample_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<DbSpeakerVoiceprint> for SpeakerVoiceprint {
    fn from(r: DbSpeakerVoiceprint) -> Self {
        let embedding: Vec<f64> = serde_json::from_value(r.embedding_json).unwrap_or_default();
        Self {
            id: r.id,
            workspace_id: r.workspace_id,
            user_id: r.user_id,
            speaker_name: r.speaker_name,
            email: r.email,
            embedding,
            sample_count: r.sample_count,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

/// Enrolls or updates a speaker's voiceprint embedding.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertVoiceprintInput {
    pub speaker_name: String,
    #[serde(default)]
    pub email: String,
    pub embedding: Vec<f64>,
}

/// Describes one acoustic speaker cluster detected during a meeting.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpeakerClusterInput {
    pub cluster_label: String,
    #[serde(default)]
    pub embedding: Vec<f64>,
    #[serde(default)]
    pub explicit_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub save_voiceprint: bool,
}

/// Binds acoustic speaker clusters to voiceprints, attendee hints, or explicit
/// names.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchSpeakersInput {
    pub clusters: Vec<SpeakerClusterInput>,
    #[serde(default)]
    pub attendee_hints: Vec<MeetingAttendee>,
    #[serde(default)]
    pub threshold: f64,
}

/// Reports how a single cluster label was resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedSpeaker {
    pub cluster_label: String,
    pub speaker_name: String,
    /// `"explicit"`, `"voiceprint"`, `"attendee"`, or `"unmatched"`.
    pub source: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub similarity: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub voiceprint_id: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub enrolled: bool,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Returns the updated recording and cluster resolution details.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchSpeakersResult {
    pub recording: Recording,
    pub matches: Vec<MatchedSpeaker>,
    pub speaker_map: HashMap<String, String>,
}

/// Computes the cosine similarity between two equal-length vectors.
pub fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0;
    let mut norm_a = 0.0;
    let mut norm_b = 0.0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        if !x.is_finite() || !y.is_finite() {
            return 0.0;
        }
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a.sqrt() * norm_b.sqrt())
}

fn validate_embedding(emb: &[f64]) -> Result<(), AppError> {
    if emb.is_empty() {
        return Err(AppError::invalid("embedding", "must not be empty"));
    }
    let mut norm_sq = 0.0;
    for &v in emb {
        if !v.is_finite() {
            return Err(AppError::invalid(
                "embedding",
                "must contain finite numbers",
            ));
        }
        norm_sq += v * v;
    }
    if norm_sq == 0.0 {
        return Err(AppError::invalid(
            "embedding",
            "must not be the zero vector",
        ));
    }
    Ok(())
}

async fn upsert_voiceprint_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    ws: Uuid,
    user: Uuid,
    input: &UpsertVoiceprintInput,
) -> Result<SpeakerVoiceprint, AppError> {
    let name = input.speaker_name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(AppError::invalid(
            "speaker_name",
            "must be between 1 and 120 characters",
        ));
    }
    validate_embedding(&input.embedding)?;
    let mut email = input.email.trim().to_owned();

    let select_sql = format!(
        "SELECT {VOICEPRINT_COLUMNS} FROM speaker_voiceprints \
         WHERE workspace_id = $1 AND user_id = $2 AND speaker_name = $3 FOR UPDATE"
    );
    let existing =
        sqlx::query_as::<_, DbSpeakerVoiceprint>(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(ws)
            .bind(user)
            .bind(name)
            .fetch_optional(&mut **tx)
            .await
            .map_err(AppError::internal)?
            .map(SpeakerVoiceprint::from);

    let Some(existing) = existing else {
        let emb_json = serde_json::to_value(&input.embedding).map_err(AppError::internal)?;
        let insert_sql = format!(
            "INSERT INTO speaker_voiceprints (
                workspace_id, user_id, speaker_name, email, embedding_json, sample_count
             ) VALUES ($1, $2, $3, $4, $5, 1)
             RETURNING {VOICEPRINT_COLUMNS}"
        );
        let row =
            sqlx::query_as::<_, DbSpeakerVoiceprint>(sqlx::AssertSqlSafe(insert_sql.as_str()))
                .bind(ws)
                .bind(user)
                .bind(name)
                .bind(&email)
                .bind(emb_json)
                .fetch_one(&mut **tx)
                .await
                .map_err(AppError::internal)?;
        return Ok(SpeakerVoiceprint::from(row));
    };

    let (next_count, next_emb) =
        if existing.embedding.len() == input.embedding.len() && existing.sample_count >= 1 {
            let next_count = existing.sample_count + 1;
            let w_old = f64::from(existing.sample_count);
            let denom = f64::from(next_count);
            let emb: Vec<f64> = existing
                .embedding
                .iter()
                .zip(input.embedding.iter())
                .map(|(&old, &new)| (old * w_old + new) / denom)
                .collect();
            (next_count, emb)
        } else {
            (1, input.embedding.clone())
        };
    if email.is_empty() {
        email = existing.email;
    }
    let emb_json = serde_json::to_value(&next_emb).map_err(AppError::internal)?;
    let update_sql = format!(
        "UPDATE speaker_voiceprints
         SET email = $4,
             embedding_json = $5,
             sample_count = $6,
             updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3
         RETURNING {VOICEPRINT_COLUMNS}"
    );
    let row = sqlx::query_as::<_, DbSpeakerVoiceprint>(sqlx::AssertSqlSafe(update_sql.as_str()))
        .bind(existing.id)
        .bind(ws)
        .bind(user)
        .bind(&email)
        .bind(emb_json)
        .bind(next_count)
        .fetch_one(&mut **tx)
        .await
        .map_err(AppError::internal)?;
    Ok(SpeakerVoiceprint::from(row))
}

impl Service {
    /// Returns all saved speaker voiceprints for `(ws, user)`.
    pub async fn list_voiceprints(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Vec<SpeakerVoiceprint>, AppError> {
        let sql = format!(
            "SELECT {VOICEPRINT_COLUMNS} FROM speaker_voiceprints \
             WHERE workspace_id = $1 AND user_id = $2 \
             ORDER BY updated_at DESC, speaker_name ASC"
        );
        let rows = sqlx::query_as::<_, DbSpeakerVoiceprint>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(rows.into_iter().map(SpeakerVoiceprint::from).collect())
    }

    /// Creates a new voiceprint or updates an existing one using a running
    /// weighted average over `sample_count`.
    pub async fn upsert_voiceprint(
        &self,
        ws: Uuid,
        user: Uuid,
        input: UpsertVoiceprintInput,
    ) -> Result<SpeakerVoiceprint, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let saved = upsert_voiceprint_tx(&mut tx, ws, user, &input).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(saved)
    }

    /// Removes a saved voiceprint owned by `(ws, user)`.
    pub async fn delete_voiceprint(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM speaker_voiceprints WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Matches acoustic speaker clusters against saved voiceprints (cosine
    /// similarity >= 0.78 by default), falls back to unmatched attendee hints
    /// or explicit names, atomically relabels transcript segments, rebuilds
    /// `transcript_text`, sets `diarization_status = "matched"`, and optionally
    /// enrolls confirmed voiceprints.
    pub async fn match_speakers(
        &self,
        ws: Uuid,
        user: Uuid,
        recording_id: Uuid,
        input: MatchSpeakersInput,
    ) -> Result<MatchSpeakersResult, AppError> {
        let threshold = if input.threshold <= 0.0 || input.threshold > 1.0 {
            DEFAULT_VOICEPRINT_MATCH_THRESHOLD
        } else {
            input.threshold
        };
        let voiceprints = self.list_voiceprints(ws, user).await?;

        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let select_sql = format!(
            "SELECT {RECORDING_COLUMNS} FROM meeting_recordings \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"
        );
        let mut cur = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(recording_id)
                .bind(ws)
                .bind(user)
                .fetch_one(&mut *tx)
                .await
                .map_err(map_sqlx_err)?,
        );

        let mut combined_atts = input.attendee_hints.clone();
        combined_atts.extend(cur.attendees.iter().cloned());
        let attendees = normalize_attendees(&combined_atts);
        if !input.attendee_hints.is_empty() && cur.attendees.is_empty() {
            cur.attendees = normalize_attendees(&input.attendee_hints);
        }

        let mut used_names: HashSet<String> = HashSet::new();
        for c in &input.clusters {
            let name = c.explicit_name.trim();
            if !name.is_empty() {
                used_names.insert(name.to_ascii_lowercase());
            }
        }

        let mut speaker_map = cur.speaker_map.clone();
        let mut matches = Vec::with_capacity(input.clusters.len());

        for cluster in &input.clusters {
            let label = cluster.cluster_label.trim();
            if label.is_empty() {
                continue;
            }
            let mut ms = MatchedSpeaker {
                cluster_label: label.to_owned(),
                speaker_name: label.to_owned(),
                source: "unmatched".to_owned(),
                similarity: 0.0,
                voiceprint_id: String::new(),
                enrolled: false,
            };

            let explicit = cluster.explicit_name.trim();
            if !explicit.is_empty() {
                ms.speaker_name = explicit.to_owned();
                ms.source = "explicit".to_owned();
            } else if !cluster.embedding.is_empty() {
                let mut best_vp: Option<&SpeakerVoiceprint> = None;
                let mut best_sim = 0.0;
                for vp in &voiceprints {
                    let sim = cosine_similarity(&cluster.embedding, &vp.embedding);
                    if sim >= threshold && sim > best_sim {
                        best_sim = sim;
                        best_vp = Some(vp);
                    }
                }
                if let Some(vp) = best_vp {
                    ms.speaker_name = vp.speaker_name.clone();
                    ms.source = "voiceprint".to_owned();
                    ms.similarity = best_sim;
                    ms.voiceprint_id = vp.id.to_string();
                    used_names.insert(vp.speaker_name.to_ascii_lowercase());
                }
            }

            if ms.source == "unmatched" {
                for att in &attendees {
                    let candidate = if !att.name.trim().is_empty() {
                        att.name.trim()
                    } else {
                        att.email.trim()
                    };
                    if candidate.is_empty() || used_names.contains(&candidate.to_ascii_lowercase())
                    {
                        continue;
                    }
                    ms.speaker_name = candidate.to_owned();
                    ms.source = "attendee".to_owned();
                    used_names.insert(candidate.to_ascii_lowercase());
                    break;
                }
            }

            if ms.source != "unmatched" && !ms.speaker_name.is_empty() {
                speaker_map.insert(label.to_owned(), ms.speaker_name.clone());
            }

            if cluster.save_voiceprint
                && !cluster.embedding.is_empty()
                && ms.source != "unmatched"
                && !ms.speaker_name.is_empty()
            {
                let mut email = cluster.email.trim().to_owned();
                if email.is_empty() {
                    for att in &attendees {
                        if att.name.trim().eq_ignore_ascii_case(&ms.speaker_name) {
                            email = att.email.trim().to_owned();
                            break;
                        }
                    }
                }
                let vp = upsert_voiceprint_tx(
                    &mut tx,
                    ws,
                    user,
                    &UpsertVoiceprintInput {
                        speaker_name: ms.speaker_name.clone(),
                        email,
                        embedding: cluster.embedding.clone(),
                    },
                )
                .await?;
                ms.voiceprint_id = vp.id.to_string();
                ms.enrolled = true;
            }

            matches.push(ms);
        }

        for seg in &mut cur.segments {
            if let Some(mapped) = speaker_map.get(seg.speaker.trim())
                && !mapped.is_empty()
            {
                seg.speaker = mapped.clone();
            }
        }
        cur.transcript_text = format_transcript(&cur.segments);
        cur.speaker_map = speaker_map;
        cur.diarization_status = DIARIZATION_MATCHED.to_owned();

        let seg_json = serde_json::to_value(&cur.segments).map_err(AppError::internal)?;
        let map_json = serde_json::to_value(&cur.speaker_map).map_err(AppError::internal)?;
        let att_json = serde_json::to_value(&cur.attendees).map_err(AppError::internal)?;

        let update_sql = format!(
            "UPDATE meeting_recordings
             SET speaker_map_json = $4,
                 diarization_status = $5,
                 segments_json = $6,
                 transcript_text = $7,
                 attendees_json = $8,
                 updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
             RETURNING {RECORDING_COLUMNS}"
        );
        let updated = Recording::from(
            sqlx::query_as::<_, MeetingRecording>(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(recording_id)
                .bind(ws)
                .bind(user)
                .bind(map_json)
                .bind(&cur.diarization_status)
                .bind(seg_json)
                .bind(&cur.transcript_text)
                .bind(att_json)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?,
        );
        tx.commit().await.map_err(AppError::internal)?;

        let speaker_map = updated.speaker_map.clone();
        Ok(MatchSpeakersResult {
            recording: updated,
            matches,
            speaker_map,
        })
    }
}
