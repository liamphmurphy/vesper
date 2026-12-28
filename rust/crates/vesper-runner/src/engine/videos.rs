//! Chat videos a coding chat renders.
//!
//! A coding chat's video renderer reports progress, stills, filmstrip cells,
//! preview and poster as files in the job's directory, which the runner copies
//! every [`VIDEO_SYNC_INTERVAL`] while the turn runs. Chat audio rides the
//! same ticker via [`Runner::tick_audio`] and [`Runner::fail_leftover_audio`]
//! (`audio.rs`).

use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::audio::AudioStamps;
use super::execution::{Ctx, db, is_no_rows, one};
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::runner_start::ws_id;
use super::videofiles::{VIDEO_MAX_OUTPUT_BYTES, VideoFile, VideoFilesRequest};
use crate::runs::attachments::generated_image_type;
use crate::runs::chat_videos::{
    VIDEO_FAILURE_ERROR, VIDEO_FAILURE_STOPPED, VIDEO_MAX_STILLS, VIDEO_OUTPUT_FILE,
    VIDEO_POSTER_FILE, VIDEO_PREVIEW_FILE, VIDEO_PROGRESS_FILE, VIDEO_STAGE_ENCODE,
    VIDEO_STAGE_RENDER, VIDEO_STAGE_SAVE, VIDEO_STRIP_CELLS, video_dir,
};
use crate::runs::mp4::{Mp4Error, read_video_info};
use crate::store::chat as qc;
use crate::store::chat_videos::{
    self as qv, CreateLibraryVideoParams, FailChatVideoJobParams, FinishChatVideoJobParams,
    SetChatVideoProgressParams, UpsertChatVideoFrameParams,
};
use crate::store::models::ChatVideoJob;
use crate::store::runs as qs;

/// How often the runner copies a chat video's files while the turn runs.
pub const VIDEO_SYNC_INTERVAL: Duration = Duration::from_secs(2);

/// How much of the renderer the card shows while it's written.
const VIDEO_SCRIPT_TAIL_LINES: usize = 6;

static STILL_NAME: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"^stills/0*(\d{1,7})\.(png|jpe?g|webp)$").expect("valid regex")
});

static STRIP_NAME: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"^strip/0*(\d{1,2})\.(png|jpe?g|webp)$").expect("valid regex")
});

static UNSAFE_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new("[^a-z0-9]+").expect("valid regex")
});

/// What a renderer writes to `progress.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VideoProgress {
    pub frames_done: i64,
    pub frames_total: i64,
    pub stage: String,
    pub note: String,
}

/// Decodes a `progress.json` leniently: `null`
/// leaves a field at its zero value and invalid UTF-8 becomes U+FFFD. Returns
/// `None` for invalid or half-written JSON.
pub fn parse_video_progress(data: &[u8]) -> Option<VideoProgress> {
    #[derive(Deserialize)]
    struct Lenient {
        #[serde(default)]
        frames_done: Option<i64>,
        #[serde(default)]
        frames_total: Option<i64>,
        #[serde(default)]
        stage: Option<String>,
        #[serde(default)]
        note: Option<String>,
    }
    let p: Lenient = serde_json::from_str(&String::from_utf8_lossy(data)).ok()?;
    Some(VideoProgress {
        frames_done: p.frames_done.unwrap_or_default(),
        frames_total: p.frames_total.unwrap_or_default(),
        stage: p.stage.unwrap_or_default(),
        note: p.note.unwrap_or_default(),
    })
}

/// Clamps frame counters and normalizes the note to one line of at most 120 chars.
pub fn clean_progress(mut p: VideoProgress) -> VideoProgress {
    p.frames_total = p.frames_total.clamp(0, 10_000_000);
    p.frames_done = p.frames_done.clamp(0, p.frames_total);
    if p.frames_total == 0 {
        p.frames_done = 0;
    }
    p.note = p.note.replace('\n', " ").trim().to_string();
    if p.note.chars().count() > 120 {
        p.note = p.note.chars().take(120).collect();
    }
    p
}

/// Counts the renderer's lines and keeps its last few non-empty ones.
pub fn script_tail(src: &str) -> (usize, String) {
    let src = src.trim_end_matches('\n');
    if src.is_empty() {
        return (0, String::new());
    }
    let all: Vec<&str> = src.split('\n').collect();
    let mut tail: Vec<String> = Vec::with_capacity(VIDEO_SCRIPT_TAIL_LINES);
    for line in all.iter().rev() {
        if tail.len() >= VIDEO_SCRIPT_TAIL_LINES {
            break;
        }
        let l = line.trim_end_matches([' ', '\t', '\r']);
        if l.trim().is_empty() {
            continue;
        }
        let clipped: String = if l.chars().count() > 160 {
            l.chars().take(160).collect()
        } else {
            l.to_string()
        };
        tail.push(clipped);
    }
    tail.reverse();
    (all.len(), tail.join("\n"))
}

/// Names the frame a file in the job's directory fills.
pub fn frame_slot(rel: &str) -> Option<(&'static str, i32)> {
    match rel {
        VIDEO_PREVIEW_FILE => return Some(("preview", 0)),
        VIDEO_POSTER_FILE => return Some(("poster", 0)),
        _ => {}
    }
    if let Some(m) = STILL_NAME.captures(rel)
        && let Some(num) = m.get(1)
        && let Ok(n) = num.as_str().parse::<i32>()
    {
        return Some(("still", n));
    }
    if let Some(m) = STRIP_NAME.captures(rel)
        && let Some(num) = m.get(1)
        && let Ok(n) = num.as_str().parse::<i32>()
    {
        if i64::from(n) < VIDEO_STRIP_CELLS {
            return Some(("strip", n));
        }
        return None;
    }
    None
}

/// A download name from the title, e.g. `black-cat-rainy-street.mp4`.
pub fn video_filename(title: &str) -> String {
    let lower = title.to_lowercase();
    let replaced = UNSAFE_FILENAME.replace_all(&lower, "-");
    let mut s = replaced.trim_matches('-').to_string();
    if s.len() > 80 {
        // Only ASCII letters, digits and '-' remain: byte 80 is a char boundary.
        s.truncate(80);
        s = s.trim_end_matches('-').to_string();
    }
    if s.is_empty() {
        s = "video".into();
    }
    format!("{s}.mp4")
}

#[derive(Default)]
struct VideoSyncState {
    stamps: AudioStamps,
    progress: HashMap<Uuid, VideoProgress>,
    script: HashMap<Uuid, (usize, String)>,
}

/// Copies the files of a chat run's video and audio jobs. One lives for one
/// turn; `stamps` remembers what it already copied so a file is read once per
/// change.
pub struct VideoSync {
    r: Arc<Runner>,
    c: RunCtx,
    secret: HashMap<String, String>,
    state: AsyncMutex<VideoSyncState>,
}

impl VideoSync {
    /// Creates a new sync worker for one chat turn.
    pub fn new(r: Arc<Runner>, c: RunCtx, secret: HashMap<String, String>) -> Self {
        VideoSync {
            r,
            c,
            secret,
            state: AsyncMutex::new(VideoSyncState::default()),
        }
    }

    /// Copies what changed for each running job and, for one the agent
    /// finished, stores its video. `final_pass` is the pass after the turn
    /// ended: a job still running then can't be finished any more.
    pub async fn tick(&self, ctx: &Ctx, final_pass: bool) {
        let mut state = self.state.lock().await;
        let jobs = match qv::running_chat_video_jobs(&self.r.pool, Some(self.c.run.id)).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %self.c.run.id, %err, "chat videos");
                return;
            }
        };
        for job in &jobs {
            self.sync_job(ctx, &mut state, job).await;
            if job.stage == VIDEO_STAGE_SAVE {
                self.r.save_chat_video(ctx, &self.c, job, final_pass).await;
            }
        }
        self.r
            .tick_audio(ctx, &self.c, &mut state.stamps, final_pass)
            .await;
    }

    async fn sync_job(&self, ctx: &Ctx, state: &mut VideoSyncState, job: &ChatVideoJob) {
        if self.r.blobs.is_none() || self.r.cfg.attachment_bucket.is_empty() {
            return;
        }
        let dir = video_dir(job.id);
        let known_snapshot = state.stamps.entry(job.id).or_default().clone();
        let req = VideoFilesRequest {
            dir: dir.clone(),
            script: job.script_path.clone(),
            known: known_snapshot,
        };
        let files = match self
            .r
            .backend
            .read_video_files(&ctx.cancel, &ws_id(&self.c.run), &req)
            .await
        {
            Ok(f) => f,
            Err(err) => {
                tracing::warn!(run = %self.c.run.id, video = %job.id, %err, "read chat video files");
                return;
            }
        };
        let mut prog = state.progress.get(&job.id).cloned();
        let mut script = state.script.get(&job.id).cloned();
        let dir_prefix = format!("{dir}/");
        for f in files {
            let rel = f.path.strip_prefix(&dir_prefix).unwrap_or(&f.path);
            if !job.script_path.is_empty() && f.path == job.script_path {
                let (lines, tail) = match std::str::from_utf8(&f.data) {
                    Ok(s) => script_tail(&redact(s, &self.secret)),
                    Err(_) => (0, String::new()),
                };
                script = Some((lines, tail));
            } else if rel == VIDEO_PROGRESS_FILE {
                // Half-written: the next tick reads it again.
                let Some(p) = parse_video_progress(&f.data) else {
                    continue;
                };
                prog = Some(clean_progress(p));
            } else {
                let Some((kind, idx)) = frame_slot(rel) else {
                    continue;
                };
                if !self.store_frame(state, job, kind, idx, &f).await {
                    continue;
                }
            }
            state
                .stamps
                .entry(job.id)
                .or_default()
                .insert(f.path, f.stamp);
        }
        if let Some(ref p) = prog {
            state.progress.insert(job.id, p.clone());
        }
        if let Some(ref s) = script {
            state.script.insert(job.id, s.clone());
        }
        if prog.is_none() && script.is_none() {
            return;
        }
        let prog = prog.unwrap_or_else(|| VideoProgress {
            frames_done: i64::from(job.frames_done),
            frames_total: i64::from(job.frames_total),
            stage: String::new(),
            note: job.stage_note.clone(),
        });
        let (lines, tail) =
            script.unwrap_or_else(|| (job.script_lines.max(0) as usize, job.script_tail.clone()));
        let frames_done = i32::try_from(prog.frames_done).unwrap_or(i32::MAX);
        let frames_total = i32::try_from(prog.frames_total).unwrap_or(i32::MAX);
        let script_lines = i32::try_from(lines).unwrap_or(i32::MAX);
        let encoding = prog.stage == VIDEO_STAGE_ENCODE;
        if frames_done == job.frames_done
            && frames_total == job.frames_total
            && prog.note == job.stage_note
            && script_lines == job.script_lines
            && tail == job.script_tail
            && !(encoding && job.stage == VIDEO_STAGE_RENDER)
        {
            return;
        }
        let params = SetChatVideoProgressParams {
            id: job.id,
            frames_done,
            frames_total,
            stage_note: prog.note,
            script_lines,
            script_tail: tail,
            encoding,
        };
        if let Err(err) = qv::set_chat_video_progress(&self.r.pool, &params).await {
            tracing::warn!(video = %job.id, %err, "chat video progress");
        }
    }

    /// Copies one picture, replacing the slot's earlier one. Reports whether
    /// the file was handled (stored, or refused for good).
    async fn store_frame(
        &self,
        state: &VideoSyncState,
        job: &ChatVideoJob,
        kind: &str,
        idx: i32,
        f: &VideoFile,
    ) -> bool {
        let Some(blobs) = self.r.blobs.as_ref() else {
            return false;
        };
        let Some(ct) = generated_image_type(&f.data) else {
            return true; // not a picture; skipped until it changes
        };
        if kind == "still" {
            let n = state
                .stamps
                .get(&job.id)
                .map(|m| {
                    m.keys()
                        .filter(|p| p.contains("/stills/") && p.as_str() != f.path)
                        .count()
                })
                .unwrap_or(0);
            if n >= VIDEO_MAX_STILLS {
                return true;
            }
        }
        let mut tag = Uuid::new_v4().to_string();
        tag.truncate(8);
        let key = format!(
            "chat-videos/{}/{}/{kind}-{idx}-{tag}",
            job.workspace_id, job.id
        );
        if let Err(err) = blobs
            .put(&self.r.cfg.attachment_bucket, &key, f.data.clone(), ct)
            .await
        {
            tracing::warn!(video = %job.id, %err, "store chat video frame");
            return false;
        }
        let params = UpsertChatVideoFrameParams {
            job_id: job.id,
            kind: kind.to_string(),
            idx,
            blob_key: key.clone(),
            content_type: ct.to_string(),
            size_bytes: f.data.len() as i64,
            source_stamp: f.stamp.clone(),
        };
        match qv::upsert_chat_video_frame(&self.r.pool, &params).await {
            Ok(replaced) => {
                if !replaced.is_empty() {
                    let _ = blobs.delete(&self.r.cfg.attachment_bucket, &replaced).await;
                }
                true
            }
            Err(err) => {
                tracing::warn!(video = %job.id, %err, "record chat video frame");
                let _ = blobs.delete(&self.r.cfg.attachment_bucket, &key).await;
                false
            }
        }
    }
}

impl Runner {
    /// Copies the run's video and audio files every [`VIDEO_SYNC_INTERVAL`] until the returned
    /// [`StopFn`] is called. Stopping waits for any copy in flight, runs the final pass, and fails
    /// any leftover jobs.
    pub async fn start_video_sync(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        sensitive: &HashMap<String, String>,
    ) -> StopFn {
        let sync = Arc::new(VideoSync::new(
            Arc::clone(self),
            c.clone(),
            sensitive.clone(),
        ));
        let done = CancellationToken::new();
        let handle = {
            let sync = Arc::clone(&sync);
            let done = done.clone();
            let ctx = ctx.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval_at(
                    tokio::time::Instant::now() + VIDEO_SYNC_INTERVAL,
                    VIDEO_SYNC_INTERVAL,
                );
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        () = done.cancelled() => return,
                        () = ctx.cancel.cancelled() => return,
                        _ = interval.tick() => {
                            sync.tick(&ctx, false).await;
                        }
                    }
                }
            })
        };
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        StopFn::new(move || {
            Box::pin(async move {
                done.cancel();
                let _ = handle.await;
                r.finish_video_sync(&ctx, &sync).await;
            })
        })
    }

    /// Final pass after a chat turn ends: copies the last files, stores a
    /// video the agent finished, and fails any job left running (stopped, if
    /// the person stopped the reply).
    pub async fn finish_video_sync(&self, ctx: &Ctx, sync: &VideoSync) {
        sync.tick(ctx, true).await;
        self.fail_leftover_audio(ctx, &sync.c).await;
        let jobs = match qv::running_chat_video_jobs(&self.pool, Some(sync.c.run.id)).await {
            Ok(j) => j,
            Err(err) => {
                tracing::warn!(run = %sync.c.run.id, %err, "chat videos");
                return;
            }
        };
        if jobs.is_empty() {
            return;
        }
        let (mut kind, mut reason) = (
            VIDEO_FAILURE_ERROR,
            "The reply ended before the video was finished.",
        );
        if let Ok(Some(run)) = qs::get_run(&self.pool, sync.c.run.id, sync.c.run.workspace_id).await
            && run.state != "running"
        {
            (kind, reason) = (
                VIDEO_FAILURE_STOPPED,
                "Stopped before the video was finished.",
            );
        }
        for j in &jobs {
            self.fail_chat_video(j, kind, reason).await;
        }
    }

    async fn fail_chat_video(&self, job: &ChatVideoJob, kind: &str, reason: &str) {
        let p = FailChatVideoJobParams {
            id: job.id,
            error: Some(reason.to_string()),
            failure_kind: Some(kind.to_string()),
            error_log: String::new(),
        };
        if let Err(err) = qv::fail_chat_video_job(&self.pool, &p).await {
            tracing::warn!(video = %job.id, %err, "fail chat video");
        }
    }

    /// Stores a finished job's video and keeps it in the Library. A file that
    /// isn't there yet is waited for until the turn ends (`final_pass`).
    async fn save_chat_video(&self, ctx: &Ctx, c: &RunCtx, job: &ChatVideoJob, final_pass: bool) {
        let Some(blobs) = self
            .blobs
            .as_ref()
            .filter(|_| !self.cfg.attachment_bucket.is_empty())
        else {
            self.fail_chat_video(
                job,
                VIDEO_FAILURE_ERROR,
                "Vesper has no storage configured for videos, so it couldn't be saved.",
            )
            .await;
            return;
        };
        let out = format!("{}/{VIDEO_OUTPUT_FILE}", video_dir(job.id));
        let (f, size) = match self
            .backend
            .open_workspace_file(&ctx.cancel, &ws_id(&c.run), &out, VIDEO_MAX_OUTPUT_BYTES)
            .await
        {
            Ok(v) => v,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if final_pass {
                    self.fail_chat_video(
                        job,
                        VIDEO_FAILURE_ERROR,
                        &format!("There was no video file at {out}."),
                    )
                    .await;
                }
                return;
            }
            Err(err) => {
                self.fail_chat_video(
                    job,
                    VIDEO_FAILURE_ERROR,
                    &format!("The video couldn't be read: {err}"),
                )
                .await;
                return;
            }
        };
        if size == 0 {
            self.fail_chat_video(job, VIDEO_FAILURE_ERROR, "The video file is empty.")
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
                tracing::warn!(video = %job.id, %err, "library usage");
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
            self.fail_chat_video(
                job,
                VIDEO_FAILURE_ERROR,
                &format!("{scope} is full ({label}), so the video couldn't be saved."),
            )
            .await;
            return;
        }
        let mut data = Vec::new();
        let copied = f.take(size as u64).read_to_end(&mut data).await;
        if copied.is_err() || data.len() as i64 != size {
            self.fail_chat_video(
                job,
                VIDEO_FAILURE_ERROR,
                "The video couldn't be copied out of the workspace.",
            )
            .await;
            return;
        }
        let info = match read_video_info(&data, size) {
            Ok(info) => info,
            Err(Mp4Error::NotMp4) => {
                self.fail_chat_video(
                    job,
                    VIDEO_FAILURE_ERROR,
                    &format!("The file at {out} isn't an MP4 video."),
                )
                .await;
                return;
            }
            Err(_) => Default::default(),
        };
        let mut tag = Uuid::new_v4().to_string();
        tag.truncate(8);
        let key = format!(
            "chat-videos/{}/{}/video-{tag}.mp4",
            job.workspace_id, job.id
        );
        if let Err(err) = blobs
            .put(&self.cfg.attachment_bucket, &key, data, "video/mp4")
            .await
        {
            tracing::warn!(video = %job.id, %err, "store chat video");
            self.fail_chat_video(job, VIDEO_FAILURE_ERROR, "The video couldn't be stored.")
                .await;
            return;
        }
        let poster = self.copy_video_poster(job).await;
        let (width, height) = if info.width == 0 || info.height == 0 {
            (job.width, job.height)
        } else {
            (
                i32::try_from(info.width).unwrap_or(job.width),
                i32::try_from(info.height).unwrap_or(job.height),
            )
        };
        let duration = if info.duration_ms == 0 {
            job.duration_ms
        } else {
            i32::try_from(info.duration_ms).unwrap_or(i32::MAX)
        };
        let filename = video_filename(&job.title);
        let r: Result<(), AppError> = async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let mut lib = None;
            // A chat deleted meanwhile keeps nothing in the Library; the sweep
            // removes the job and its video.
            if job.chat_id.is_some() {
                let p = CreateLibraryVideoParams {
                    workspace_id: job.workspace_id,
                    user_id: job.user_id,
                    title: job.title.clone(),
                    filename: filename.clone(),
                    content_type: "video/mp4".into(),
                    size_bytes: size,
                    blob_key: key.clone(),
                    chat_id: job.chat_id,
                    message_id: job.message_id,
                    persona_id: job.persona_id,
                    duration_ms: Some(duration),
                    width: Some(width),
                    height: Some(height),
                    poster_key: poster.clone(),
                };
                lib = Some(one(qv::create_library_video(&mut *tx, &p).await)?.id);
            }
            let p = FinishChatVideoJobParams {
                id: job.id,
                output_blob_key: Some(key.clone()),
                output_filename: Some(filename.clone()),
                output_content_type: Some("video/mp4".into()),
                output_size_bytes: Some(size),
                output_codec: info.codec.clone(),
                output_duration_ms: Some(duration),
                library_item_id: lib,
            };
            one(qv::finish_chat_video_job(&mut *tx, &p).await)?;
            tx.commit().await.map_err(db)
        }
        .await;
        if let Err(err) = r {
            tracing::warn!(video = %job.id, %err, "record chat video");
            let _ = blobs.delete(&self.cfg.attachment_bucket, &key).await;
            if let Some(ref p) = poster {
                let _ = blobs.delete(&self.cfg.attachment_bucket, p).await;
            }
            if !is_no_rows(&err) {
                self.fail_chat_video(job, VIDEO_FAILURE_ERROR, "The video couldn't be saved.")
                    .await;
            }
        }
    }

    /// Gives the Library item its own copy of the job's poster: the poster
    /// frame, else the middle still, else the last preview.
    async fn copy_video_poster(&self, job: &ChatVideoJob) -> Option<String> {
        let attachments = self.attachments.as_ref()?;
        let blobs = self.blobs.as_ref()?;
        let frames = qv::chat_video_frames(&self.pool, &[job.id]).await.ok()?;
        let mut stills = Vec::new();
        let mut pick = None;
        for f in &frames {
            match f.kind.as_str() {
                "poster" => pick = Some(f),
                "still" => stills.push(f),
                _ => {}
            }
        }
        if pick.is_none() && !stills.is_empty() {
            pick = Some(stills[stills.len() / 2]);
        }
        if pick.is_none() {
            for f in &frames {
                if f.kind == "preview" {
                    pick = Some(f);
                }
            }
        }
        let pick = pick?;
        let limit = u64::try_from(pick.size_bytes.max(0)).unwrap_or(0);
        let body = attachments
            .get(&self.cfg.attachment_bucket, &pick.blob_key, limit)
            .await
            .ok()?;
        let key = format!(
            "library-posters/{}/{}/{}",
            job.workspace_id,
            job.user_id,
            Uuid::new_v4()
        );
        blobs
            .put(&self.cfg.attachment_bucket, &key, body, &pick.content_type)
            .await
            .ok()?;
        Some(key)
    }
}

#[cfg(test)]
#[path = "videos_tests.rs"]
mod tests;
