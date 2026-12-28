//! Chat audio a coding chat renders.
//!
//! Chat audio rides the video sync's ticker (`videos.rs`): a coding chat's
//! audio renderer reports one progress file per job, and a finished file is
//! stored once the agent calls finish_audio. `videos.rs` calls
//! [`Runner::tick_audio`] on each sync tick and [`Runner::fail_leftover_audio`]
//! when the turn finishes. The sync's per-job stamps (`videoSync.stamps`) are
//! the caller's [`AudioStamps`].
//!
//! The decoder seeks, so the file is read into memory (it is at most
//! [`AUDIO_MAX_OUTPUT_BYTES`]) and seeked there.

use std::collections::HashMap;
use std::io::{Cursor, ErrorKind};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::{Ctx, db, is_no_rows, one};
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::ws_id;
use super::videofiles::VideoFilesRequest;
use crate::runs::attachments::MAX_CHAT_ATTACHMENT_BYTES;
use crate::runs::audio::{AudioError, read_audio_info};
use crate::runs::chat_audio::{
    AUDIO_PROGRESS_FILE, AUDIO_STAGE_SAVE, audio_dir, audio_output_paths,
};
use crate::runs::chat_videos::{VIDEO_FAILURE_ERROR, VIDEO_FAILURE_STOPPED};
use crate::store::chat as qc;
use crate::store::chat_audio::{self as qa, FailChatAudioJobParams, FinishChatAudioJobParams};
use crate::store::library::{CreateLibraryAudioParams, create_library_audio};
use crate::store::models::ChatAudioJob;
use crate::store::runs as qs;

/// Caps a finished audio file; it matches the upload limit.
pub const AUDIO_MAX_OUTPUT_BYTES: i64 = MAX_CHAT_ATTACHMENT_BYTES;

/// What the sync already copied, per job: each file's stamp by path.
pub type AudioStamps = HashMap<Uuid, HashMap<String, String>>;

/// What a renderer writes to its job's progress.json.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AudioProgress {
    pub percent: i64,
    pub note: String,
}

/// Decodes a progress.json leniently: `null` leaves a
/// field at its zero value and invalid UTF-8 becomes U+FFFD. `None` when it
/// isn't a JSON object of that shape (say, half-written).
pub fn parse_audio_progress(data: &[u8]) -> Option<AudioProgress> {
    #[derive(Deserialize)]
    struct Lenient {
        #[serde(default)]
        percent: Option<i64>,
        #[serde(default)]
        note: Option<String>,
    }
    let p: Lenient = serde_json::from_str(&String::from_utf8_lossy(data)).ok()?;
    Some(AudioProgress {
        percent: p.percent.unwrap_or_default(),
        note: p.note.unwrap_or_default(),
    })
}

/// Clamps the percent to 0-100 and keeps the note to one line of at most
/// 120 characters.
pub fn clean_audio_progress(mut p: AudioProgress) -> AudioProgress {
    p.percent = p.percent.clamp(0, 100);
    p.note = p.note.replace('\n', " ").trim().to_string();
    if p.note.chars().count() > 120 {
        p.note = p.note.chars().take(120).collect();
    }
    p
}

/// Replaces characters that are unsafe in a filename.
static UNSAFE_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a constant, so compiling it cannot fail.
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new("[^a-z0-9]+").expect("valid regex")
});

/// The extension of `out`, with its dot ("" without one).
fn ext_of(out: &str) -> &str {
    out.rfind('.').map_or("", |i| &out[i..])
}

/// A download name from the title and the file's extension, e.g.
/// `metal-riff-demo.wav`.
pub fn audio_filename(title: &str, out: &str) -> String {
    let lower = title.to_lowercase();
    let replaced = UNSAFE_FILENAME.replace_all(&lower, "-");
    let mut s = replaced.trim_matches('-').to_string();
    if s.len() > 80 {
        // Only ASCII letters, digits and '-' are left: every index is a
        // character boundary.
        s.truncate(80);
        s = s.trim_end_matches('-').to_string();
    }
    if s.is_empty() {
        s = "audio".into();
    }
    format!("{s}{}", ext_of(out))
}

impl Runner {
    /// Copies the progress of each running audio job and, for one the agent finished, stores its
    /// file. `final_pass` is the pass after the turn ended.
    pub async fn tick_audio(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        stamps: &mut AudioStamps,
        final_pass: bool,
    ) {
        let jobs = match qa::running_chat_audio_jobs(&self.pool, Some(c.run.id)).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "chat audio");
                return;
            }
        };
        for job in jobs {
            self.sync_audio_job(ctx, c, stamps, &job).await;
            if job.stage == AUDIO_STAGE_SAVE {
                self.save_chat_audio(ctx, c, &job, final_pass).await;
            }
        }
    }

    /// Copies a job's progress.json onto its row when it changed.
    async fn sync_audio_job(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        stamps: &mut AudioStamps,
        job: &ChatAudioJob,
    ) {
        let dir = audio_dir(job.id);
        let known = stamps.entry(job.id).or_default();
        let req = VideoFilesRequest {
            dir: dir.clone(),
            script: String::new(),
            known: known.clone(),
        };
        let files = match self
            .backend
            .read_video_files(&ctx.cancel, &ws_id(&c.run), &req)
            .await
        {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(run = %c.run.id, audio = %job.id, %err, "read chat audio files");
                return;
            }
        };
        let progress = format!("{dir}/{AUDIO_PROGRESS_FILE}");
        for f in files {
            if f.path != progress {
                continue;
            }
            // Half-written: the next tick reads it again.
            let Some(p) = parse_audio_progress(&f.data) else {
                continue;
            };
            let p = clean_audio_progress(p);
            known.insert(f.path, f.stamp);
            let percent = p.percent as i32;
            if percent == job.percent && p.note == job.stage_note {
                continue;
            }
            if let Err(err) =
                qa::set_chat_audio_progress(&self.pool, percent, &p.note, job.id).await
            {
                tracing::warn!(audio = %job.id, %err, "chat audio progress");
            }
        }
    }

    /// Fails the audio jobs still running when the turn ended.
    pub async fn fail_leftover_audio(&self, _ctx: &Ctx, c: &RunCtx) {
        let jobs = match qa::running_chat_audio_jobs(&self.pool, Some(c.run.id)).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "chat audio");
                return;
            }
        };
        if jobs.is_empty() {
            return;
        }
        let (mut kind, mut reason) = (
            VIDEO_FAILURE_ERROR,
            "The reply ended before the audio was finished.",
        );
        if let Ok(Some(run)) = qs::get_run(&self.pool, c.run.id, c.run.workspace_id).await
            && run.state != "running"
        {
            (kind, reason) = (
                VIDEO_FAILURE_STOPPED,
                "Stopped before the audio was finished.",
            );
        }
        for j in &jobs {
            self.fail_chat_audio(j, kind, reason).await;
        }
    }

    async fn fail_chat_audio(&self, job: &ChatAudioJob, kind: &str, reason: &str) {
        let p = FailChatAudioJobParams {
            error: Some(reason.to_string()),
            failure_kind: Some(kind.to_string()),
            error_log: String::new(),
            id: job.id,
        };
        // A job that isn't running anymore has nothing to fail.
        if let Err(err) = qa::fail_chat_audio_job(&self.pool, &p).await {
            tracing::warn!(audio = %job.id, %err, "fail chat audio");
        }
    }

    /// Stores a finished job's file and keeps it in the Library. A file
    /// that isn't there yet is waited for until the turn ends
    /// (`final_pass`).
    async fn save_chat_audio(&self, ctx: &Ctx, c: &RunCtx, job: &ChatAudioJob, final_pass: bool) {
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.cfg.attachment_bucket.is_empty())
        else {
            self.fail_chat_audio(
                job,
                VIDEO_FAILURE_ERROR,
                "Vesper has no storage configured for audio, so it couldn't be saved.",
            )
            .await;
            return;
        };
        let eff = qc::resolve_effective_chat_resources(
            &self.pool,
            job.chat_id,
            vesper_core::space_resources::server_default_desktop_overlay_gb(),
        )
        .await;
        let max_audio_bytes = eff.audio_max_output_bytes.max(AUDIO_MAX_OUTPUT_BYTES) as u64;
        let mut found = None;
        for p in audio_output_paths(job.id) {
            match self
                .backend
                .open_workspace_file(&ctx.cancel, &ws_id(&c.run), &p, max_audio_bytes)
                .await
            {
                Ok((f, n)) => {
                    found = Some((f, n, p));
                    break;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => {
                    self.fail_chat_audio(
                        job,
                        VIDEO_FAILURE_ERROR,
                        &format!("The audio couldn't be read: {err}"),
                    )
                    .await;
                    return;
                }
            }
        }
        let Some((f, size, out)) = found else {
            if final_pass {
                let msg = format!(
                    "There was no audio file in {} (audio.wav, audio.mp3, audio.ogg or audio.m4a).",
                    audio_dir(job.id)
                );
                self.fail_chat_audio(job, VIDEO_FAILURE_ERROR, &msg).await;
            }
            return;
        };
        if size == 0 {
            self.fail_chat_audio(job, VIDEO_FAILURE_ERROR, "The audio file is empty.")
                .await;
            return;
        }
        let size = size as i64;
        let budget = match qc::resolve_media_quota_budget(
            &self.pool,
            job.workspace_id,
            job.user_id,
            None,
            job.chat_id,
        )
        .await
        {
            Ok(b) => b,
            Err(err) => {
                tracing::warn!(audio = %job.id, %err, "library usage");
                return;
            }
        };
        if !budget.can_add(size) {
            let label = budget.limit_label();
            let scope = if budget.is_space_bucket {
                "The Space media storage"
            } else {
                "The person's Library"
            };
            self.fail_chat_audio(
                job,
                VIDEO_FAILURE_ERROR,
                &format!("{scope} is full ({label}), so the audio couldn't be saved."),
            )
            .await;
            return;
        }
        // Read whole: the decoder needs to seek.
        let mut data = Vec::new();
        let copied = f.take(size as u64).read_to_end(&mut data).await;
        if copied.is_err() || data.len() as i64 != size {
            self.fail_chat_audio(
                job,
                VIDEO_FAILURE_ERROR,
                "The audio couldn't be copied out of the workspace.",
            )
            .await;
            return;
        }
        let info = match read_audio_info(&out, &mut Cursor::new(&data), size) {
            Ok(info) => info,
            Err(AudioError::NotAudio) => {
                let msg = format!("The file at {out} isn't the audio its extension says.");
                self.fail_chat_audio(job, VIDEO_FAILURE_ERROR, &msg).await;
                return;
            }
            Err(err) => {
                self.fail_chat_audio(
                    job,
                    VIDEO_FAILURE_ERROR,
                    &format!("The audio couldn't be read: {err}"),
                )
                .await;
                return;
            }
        };
        let filename = audio_filename(&job.title, &out);
        let mut tag = Uuid::new_v4().to_string();
        tag.truncate(8);
        let key = format!(
            "chat-audio/{}/{}/audio-{tag}{}",
            job.workspace_id,
            job.id,
            ext_of(&out)
        );
        if let Err(err) = blobs
            .put(&self.cfg.attachment_bucket, &key, data, &info.content_type)
            .await
        {
            tracing::warn!(audio = %job.id, %err, "store chat audio");
            self.fail_chat_audio(job, VIDEO_FAILURE_ERROR, "The audio couldn't be stored.")
                .await;
            return;
        }
        let mut duration = info.duration_ms;
        if duration == 0 {
            // A format the server can't decode: the planned length.
            duration = i64::from(job.duration_ms);
        }
        let duration = i32::try_from(duration).unwrap_or(i32::MAX);
        let r: Result<(), AppError> = async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let mut lib = None;
            // A chat deleted meanwhile keeps nothing in the Library; the
            // sweep removes the job and its file.
            if job.chat_id.is_some() {
                let p = CreateLibraryAudioParams {
                    workspace_id: job.workspace_id,
                    user_id: job.user_id,
                    title: job.title.clone(),
                    filename: filename.clone(),
                    content_type: info.content_type.clone(),
                    size_bytes: size,
                    blob_key: key.clone(),
                    source: "generated".into(),
                    chat_id: job.chat_id,
                    message_id: job.message_id,
                    persona_id: job.persona_id,
                    duration_ms: Some(duration),
                    peaks: info.peaks.clone(),
                    method: job.method.clone(),
                };
                lib = Some(one(create_library_audio(&mut *tx, &p).await)?.id);
            }
            let p = FinishChatAudioJobParams {
                id: job.id,
                output_blob_key: Some(key.clone()),
                output_filename: Some(filename.clone()),
                output_content_type: Some(info.content_type.clone()),
                output_size_bytes: Some(size),
                output_duration_ms: Some(duration),
                library_item_id: lib,
            };
            one(qa::finish_chat_audio_job(&mut *tx, &p).await)?;
            tx.commit().await.map_err(db)
        }
        .await;
        if let Err(err) = r {
            tracing::warn!(audio = %job.id, %err, "record chat audio");
            if let Err(err) = blobs.delete(&self.cfg.attachment_bucket, &key).await {
                tracing::warn!(audio = %job.id, %err, "remove unsaved chat audio");
            }
            if !is_no_rows(&err) {
                self.fail_chat_audio(job, VIDEO_FAILURE_ERROR, "The audio couldn't be saved.")
                    .await;
            }
        }
    }
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
