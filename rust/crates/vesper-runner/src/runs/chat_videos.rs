//! Port of `server/internal/runs/chat_videos.go`: a chat video is rendered by
//! the coding chat itself, with code, during its turn. The agent moves the job
//! through its stages with the video tools; the renderer it wrote reports
//! progress and preview frames as files in the job's directory, which the
//! runner copies while the turn runs (`runner/videos.go`).
//!
//! `coding_chat_turn`, `clean_video_script` and [`tail_bytes`] are shared with
//! `chat_audio`.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{chat_caps, one};
use super::chat_personas::chat_speaker_id;
use crate::store::chat as qc;
use crate::store::chat_image_jobs::running_chat_turn;
use crate::store::chat_videos as qv;
use crate::store::models::{ChatSession, ChatVideoJob, Run, RunTurn};
use crate::store::runs as q;

pub const VIDEO_STAGE_WRITE: &str = "write";
pub const VIDEO_STAGE_STILLS: &str = "stills";
pub const VIDEO_STAGE_RENDER: &str = "render";
pub const VIDEO_STAGE_ENCODE: &str = "encode";
pub const VIDEO_STAGE_SAVE: &str = "save";

/// A stage's place in the pipeline, -1 if unknown. A job may skip a stage
/// (e.g. no stills) but never goes back.
pub fn video_stage_index(stage: &str) -> i32 {
    match stage {
        VIDEO_STAGE_WRITE => 0,
        VIDEO_STAGE_STILLS => 1,
        VIDEO_STAGE_RENDER => 2,
        VIDEO_STAGE_ENCODE => 3,
        VIDEO_STAGE_SAVE => 4,
        _ => -1,
    }
}

/// Caps start_video calls in one reply.
pub const MAX_CHAT_VIDEO_JOBS_PER_TURN: i32 = 2;
/// Bounds the checks the agent reports on its stills.
pub const MAX_VIDEO_CHECKS: usize = 8;
/// Matches `chat_video_jobs.title`.
pub const MAX_VIDEO_TITLE_RUNES: usize = 200;
/// Bound what fail_video records.
pub const MAX_VIDEO_ERROR_RUNES: usize = 1000;
pub const MAX_VIDEO_LOG_BYTES: usize = 16 << 10;

// The files a renderer writes, relative to the job's directory.
pub const VIDEO_PROGRESS_FILE: &str = "progress.json";
pub const VIDEO_PREVIEW_FILE: &str = "preview.jpg";
pub const VIDEO_POSTER_FILE: &str = "poster.jpg";
pub const VIDEO_STILLS_DIR: &str = "stills";
pub const VIDEO_STRIP_DIR: &str = "strip";
pub const VIDEO_OUTPUT_FILE: &str = "video.mp4";
/// The filmstrip's length: cell i is filled once frame
/// i*frames_total/VIDEO_STRIP_CELLS has rendered.
pub const VIDEO_STRIP_CELLS: i64 = 30;
/// Bounds the stills copied for one job.
pub const VIDEO_MAX_STILLS: usize = 8;

/// Why a job failed: something went wrong...
pub const VIDEO_FAILURE_ERROR: &str = "error";
/// ...or the person stopped the reply.
pub const VIDEO_FAILURE_STOPPED: &str = "stopped";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A job's directory, relative to the workspace.
pub fn video_dir(id: Uuid) -> String {
    format!(".vesper-run/videos/{id}")
}

/// One thing the agent checked on its stills; `passed` `None` means it hasn't
/// been checked yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoCheck {
    pub label: String,
    pub passed: Option<bool>,
}

/// start_video's request.
#[derive(Clone, Debug, Default)]
pub struct StartChatVideoInput {
    pub title: String,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub duration_sec: f64,
    pub script: String,
}

/// Trims and bounds the agent's checks into the JSON stored on a job (Go does
/// this inline in `UpdateChatVideo` and `UpdateChatAudio`).
pub(super) fn clean_checks(
    checks: &[(String, Option<bool>)],
    max: usize,
) -> Result<serde_json::Value, AppError> {
    if checks.len() > max {
        return Err(AppError::invalid("checks", format!("at most {max}")));
    }
    let mut clean = Vec::with_capacity(checks.len());
    for (label, passed) in checks {
        let label = label.trim();
        let n = label.chars().count();
        if !(1..=120).contains(&n) {
            return Err(AppError::invalid(
                "checks",
                "each label must be 1–120 characters",
            ));
        }
        clean.push(serde_json::json!({"label": label, "passed": passed}));
    }
    Ok(serde_json::Value::Array(clean))
}

impl Service {
    /// Opens a video job for the reply the chat is writing. Only a chat that
    /// may run code in its workspace can render one.
    pub async fn start_chat_video(
        &self,
        ws: Uuid,
        run_id: Uuid,
        input: StartChatVideoInput,
    ) -> Result<ChatVideoJob, AppError> {
        let title = input.title.trim();
        let n = title.chars().count();
        if !(1..=MAX_VIDEO_TITLE_RUNES).contains(&n) {
            return Err(AppError::invalid(
                "title",
                format!("provide 1–{MAX_VIDEO_TITLE_RUNES} characters"),
            ));
        }
        if input.width < 16 || input.width > 7680 || input.height < 16 || input.height > 4320 {
            return Err(AppError::invalid(
                "width",
                "width must be 16–7680 and height 16–4320 pixels",
            ));
        }
        if input.fps < 1 || input.fps > 240 {
            return Err(AppError::invalid("fps", "must be 1–240"));
        }
        let dur_ms = (input.duration_sec * 1000.0) as i64;
        if !(100..=3_600_000).contains(&dur_ms) {
            return Err(AppError::invalid(
                "duration_seconds",
                "must be 0.1–3600 seconds",
            ));
        }
        let script = clean_video_script(&input.script)?;
        let (run, chat, turn) = self.video_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        one(qc::lock_chat_session(&mut *tx, chat.id, ws).await)?;
        let n = qv::count_chat_video_jobs_for_turn(&mut *tx, Some(run.id), Some(turn.id))
            .await
            .map_err(db)?;
        if n >= MAX_CHAT_VIDEO_JOBS_PER_TURN {
            return Err(AppError::conflict(format!(
                "You can render at most {MAX_CHAT_VIDEO_JOBS_PER_TURN} videos in one reply; tell the person to ask again for more."
            )));
        }
        let job = one(qv::create_chat_video_job(
            &mut *tx,
            &qv::CreateChatVideoJobParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: Some(chat.id),
                run_id: Some(run.id),
                turn_id: Some(turn.id),
                persona_id: chat_speaker_id(&chat),
                title: title.to_owned(),
                width: input.width as i32,
                height: input.height as i32,
                fps: input.fps as i32,
                duration_ms: dur_ms as i32,
                script_path: script,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(job)
    }

    /// Moves a job on to `stage` (stills, render or encode), recording the
    /// checks the agent made on its stills and the renderer's path when given.
    pub async fn update_chat_video(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
        stage: &str,
        checks: Option<&[VideoCheck]>,
        script: Option<&str>,
    ) -> Result<ChatVideoJob, AppError> {
        if stage != VIDEO_STAGE_STILLS && stage != VIDEO_STAGE_RENDER && stage != VIDEO_STAGE_ENCODE
        {
            return Err(AppError::invalid(
                "stage",
                "use stills, render or encode; finish_video saves the video and fail_video ends it",
            ));
        }
        let raw = match checks {
            None => None,
            Some(c) => {
                let pairs: Vec<(String, Option<bool>)> =
                    c.iter().map(|c| (c.label.clone(), c.passed)).collect();
                Some(clean_checks(&pairs, MAX_VIDEO_CHECKS)?)
            }
        };
        let script = match script {
            None => None,
            Some(p) => Some(clean_video_script(p)?),
        };
        self.video_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_video(&mut tx, run_id, id).await?;
        if video_stage_index(stage) < video_stage_index(&job.stage) {
            return Err(AppError::conflict(format!(
                "This video is already at {}; stages only move forward.",
                job.stage
            )));
        }
        let out = one(qv::set_chat_video_stage(
            &mut *tx,
            &qv::SetChatVideoStageParams {
                id: job.id,
                stage: stage.to_owned(),
                checks: raw,
                script_path: script,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Asks the runner to save the job's video file to the chat and the
    /// Library; the card shows it once it's stored.
    pub async fn finish_chat_video(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
    ) -> Result<ChatVideoJob, AppError> {
        self.video_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_video(&mut tx, run_id, id).await?;
        let out = one(qv::set_chat_video_stage(
            &mut *tx,
            &qv::SetChatVideoStageParams {
                id: job.id,
                stage: VIDEO_STAGE_SAVE.to_owned(),
                checks: None,
                script_path: None,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Ends a job at the stage it reached, with why and the log tail.
    pub async fn fail_chat_video(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
        reason: &str,
        log: &str,
    ) -> Result<ChatVideoJob, AppError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(AppError::invalid("error", "say what went wrong"));
        }
        let reason: String = reason.chars().take(MAX_VIDEO_ERROR_RUNES).collect();
        let log = tail_bytes(log.trim(), MAX_VIDEO_LOG_BYTES).to_owned();
        self.video_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_video(&mut tx, run_id, id).await?;
        let out = one(qv::fail_chat_video_job(
            &mut *tx,
            &qv::FailChatVideoJobParams {
                id: job.id,
                error: Some(reason),
                failure_kind: Some(VIDEO_FAILURE_ERROR.to_owned()),
                error_log: log,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Checks the run is a coding chat answering a message, returning the run,
    /// its chat and the turn being answered.
    async fn video_turn(
        &self,
        ws: Uuid,
        run_id: Uuid,
    ) -> Result<(Run, ChatSession, RunTurn), AppError> {
        self.coding_chat_turn(ws, run_id, "video", "Rendering a video")
            .await
    }

    /// [`Service::video_turn`] for any tool family: `tools` names it in the
    /// refusals ("video" for the video tools) and `task` says what needs code.
    pub(super) async fn coding_chat_turn(
        &self,
        ws: Uuid,
        run_id: Uuid,
        tools: &str,
        task: &str,
    ) -> Result<(Run, ChatSession, RunTurn), AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let run = one(q::get_run(&mut *conn, run_id, ws).await)?;
        if run.purpose != "chat" {
            return Err(AppError::conflict(format!(
                "the {tools} tools only work in a chat"
            )));
        }
        if run.state != "running" {
            return Err(AppError::conflict(format!(
                "the {tools} tools only work while you are answering a message"
            )));
        }
        let Some(chat) = qc::chat_session_for_run(&mut *conn, Some(run.id))
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "this chat run is no longer attached to a chat",
            ));
        };
        let caps = chat_caps(&mut conn, &chat).await?;
        if !caps.code {
            return Err(AppError::conflict(format!(
                "{task} needs a chat that can run code; tell the person this chat can't."
            )));
        }
        let Some(turn) = running_chat_turn(&mut *conn, run.id).await.map_err(db)? else {
            return Err(AppError::conflict(format!(
                "the {tools} tools only work while you are answering a message"
            )));
        };
        Ok((run, chat, turn))
    }
}

/// Locks one of the run's jobs, which must still be running and not being
/// saved (Go `moveChatVideo`'s checks).
async fn lock_running_video(
    conn: &mut PgConnection,
    run_id: Uuid,
    id: Uuid,
) -> Result<ChatVideoJob, AppError> {
    let Some(job) = qv::lock_chat_video_job(&mut *conn, id, Some(run_id))
        .await
        .map_err(db)?
    else {
        return Err(AppError::invalid("video_id", "not a video from this chat"));
    };
    if job.state != "running" {
        let what = match job.state.as_str() {
            "done" => "finished",
            "failed" => "failed",
            _ => "",
        };
        return Err(AppError::conflict(format!(
            "This video already {what}; start a new one with start_video if the person wants another."
        )));
    }
    if job.stage == VIDEO_STAGE_SAVE {
        return Err(AppError::conflict(
            "This video is being saved; it shows in the chat once it's stored.",
        ));
    }
    Ok(job)
}

/// Checks the renderer's path: relative, inside the workspace.
pub(super) fn clean_video_script(p: &str) -> Result<String, AppError> {
    let p = p.trim();
    if p.is_empty() {
        return Ok(String::new());
    }
    let clean = path_clean(p);
    if clean.starts_with('/') || clean == ".." || clean.starts_with("../") || clean.len() > 300 {
        return Err(AppError::invalid(
            "script",
            "give the renderer's path relative to the workspace",
        ));
    }
    Ok(clean)
}

/// Go's `path.Clean`: the shortest equivalent slash-separated path.
fn path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            _ => out.push(part),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// Keeps the last `max` bytes of `s`, starting at a character boundary.
pub fn tail_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
#[path = "chat_videos_tests.rs"]
mod tests;
