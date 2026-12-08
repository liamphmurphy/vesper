//! Port of `server/internal/runs/chat_audio.go`: a chat's audio is rendered
//! by the coding chat itself, with code, during its turn, the way a video is
//! (`chat_videos`): the agent moves the job through its stages with the audio
//! tools, the renderer it wrote reports progress as a file in the job's
//! directory, and the runner copies that while the turn runs
//! (`runner/audio.go`). There are no frames: the card shows the stages and
//! then an inline player.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::one;
use super::chat_personas::chat_speaker_id;
use super::chat_videos::{
    MAX_VIDEO_ERROR_RUNES, MAX_VIDEO_LOG_BYTES, MAX_VIDEO_TITLE_RUNES, VIDEO_FAILURE_ERROR,
    clean_checks, clean_video_script, tail_bytes,
};
use super::is_chat_purpose;
use crate::store::chat as qc;
use crate::store::chat_audio as qa;
use crate::store::chat_image_jobs::running_chat_turn;
use crate::store::models::{ChatAudioJob, ChatSession, Run, RunTurn};
use crate::store::runs as q;

pub const AUDIO_STAGE_COMPOSE: &str = "compose";
pub const AUDIO_STAGE_RENDER: &str = "render";
pub const AUDIO_STAGE_CHECK: &str = "check";
pub const AUDIO_STAGE_SAVE: &str = "save";

/// A stage's place in the pipeline (Go `audioStageOrder`; an unknown stage
/// reads as 0, as a missing map key does). A job may skip one (e.g. no check)
/// but never goes back.
fn audio_stage_order(stage: &str) -> i32 {
    match stage {
        AUDIO_STAGE_RENDER => 1,
        AUDIO_STAGE_CHECK => 2,
        AUDIO_STAGE_SAVE => 3,
        _ => 0,
    }
}

/// Caps start_audio calls in one reply.
pub const MAX_CHAT_AUDIO_JOBS_PER_TURN: i32 = 3;
/// Bounds the checks the agent reports on its render.
pub const MAX_AUDIO_CHECKS: usize = 8;
/// Matches `chat_audio_jobs.method`.
pub const MAX_AUDIO_METHOD_RUNES: usize = 200;
/// What a renderer writes to report progress.
pub const AUDIO_PROGRESS_FILE: &str = "progress.json";
/// The finished file's name without its extension: the agent writes it with
/// one of [`AUDIO_OUTPUT_EXTS`].
pub const AUDIO_OUTPUT_BASE: &str = "audio";

/// The extensions finish_audio accepts for the output file.
pub const AUDIO_OUTPUT_EXTS: [&str; 4] = [".wav", ".mp3", ".ogg", ".m4a"];

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A job's directory, relative to the workspace.
pub fn audio_dir(id: Uuid) -> String {
    format!(".vesper-run/audio/{id}")
}

/// The files finish_audio looks for, in order.
pub fn audio_output_paths(id: Uuid) -> Vec<String> {
    AUDIO_OUTPUT_EXTS
        .iter()
        .map(|ext| format!("{}/{AUDIO_OUTPUT_BASE}{ext}", audio_dir(id)))
        .collect()
}

/// One thing the agent measured on its render; `passed` `None` means it hasn't
/// been checked yet. A persona can't hear, so a check is a number: the length,
/// the peak level, a stretch of silence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCheck {
    pub label: String,
    pub passed: Option<bool>,
}

/// start_audio's request.
#[derive(Clone, Debug, Default)]
pub struct StartChatAudioInput {
    pub title: String,
    pub duration_sec: f64,
    pub method: String,
    pub script: String,
}

impl Service {
    /// Opens an audio job for the reply the chat is writing. Only a chat that
    /// may run code in its workspace can render one.
    pub async fn start_chat_audio(
        &self,
        ws: Uuid,
        run_id: Uuid,
        input: StartChatAudioInput,
    ) -> Result<ChatAudioJob, AppError> {
        let title = input.title.trim();
        let n = title.chars().count();
        if !(1..=MAX_VIDEO_TITLE_RUNES).contains(&n) {
            return Err(AppError::invalid(
                "title",
                format!("provide 1–{MAX_VIDEO_TITLE_RUNES} characters"),
            ));
        }
        let dur_ms = (input.duration_sec * 1000.0) as i64;
        if !(100..=3_600_000).contains(&dur_ms) {
            return Err(AppError::invalid(
                "duration_seconds",
                "must be 0.1–3600 seconds",
            ));
        }
        let method = clean_audio_method(&input.method)?;
        let script = clean_video_script(&input.script)?;
        let (run, chat, turn) = self.audio_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        one(qc::lock_chat_session(&mut *tx, chat.id, ws).await)?;
        let n = qa::count_chat_audio_jobs_for_turn(&mut *tx, Some(run.id), Some(turn.id))
            .await
            .map_err(db)?;
        if n >= MAX_CHAT_AUDIO_JOBS_PER_TURN {
            return Err(AppError::conflict(format!(
                "You can render at most {MAX_CHAT_AUDIO_JOBS_PER_TURN} audio files in one reply; tell the person to ask again for more."
            )));
        }
        let job = one(qa::create_chat_audio_job(
            &mut *tx,
            &qa::CreateChatAudioJobParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: Some(chat.id),
                run_id: Some(run.id),
                turn_id: Some(turn.id),
                persona_id: chat_speaker_id(&chat),
                title: title.to_owned(),
                duration_ms: dur_ms as i32,
                script_path: script,
                method,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(job)
    }

    /// Moves a job on to `stage` (render or check), recording the checks the
    /// agent made on its render, the renderer's path and the method when
    /// given.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_chat_audio(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
        stage: &str,
        checks: Option<&[AudioCheck]>,
        script: Option<&str>,
        method: Option<&str>,
    ) -> Result<ChatAudioJob, AppError> {
        if stage != AUDIO_STAGE_RENDER && stage != AUDIO_STAGE_CHECK {
            return Err(AppError::invalid(
                "stage",
                "use render or check; finish_audio saves the file and fail_audio ends it",
            ));
        }
        let raw = match checks {
            None => None,
            Some(c) => {
                let pairs: Vec<(String, Option<bool>)> =
                    c.iter().map(|c| (c.label.clone(), c.passed)).collect();
                Some(clean_checks(&pairs, MAX_AUDIO_CHECKS)?)
            }
        };
        let script = match script {
            None => None,
            Some(p) => Some(clean_video_script(p)?),
        };
        let method = match method {
            None => None,
            Some(m) => Some(clean_audio_method(m)?),
        };
        self.audio_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_audio(&mut tx, run_id, id).await?;
        if audio_stage_order(stage) < audio_stage_order(&job.stage) {
            return Err(AppError::conflict(format!(
                "This audio is already at {}; stages only move forward.",
                job.stage
            )));
        }
        let out = one(qa::set_chat_audio_stage(
            &mut *tx,
            &qa::SetChatAudioStageParams {
                stage: stage.to_owned(),
                checks: raw,
                script_path: script,
                method,
                id: job.id,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Asks the runner to save the job's file to the chat and the Library; the
    /// card shows it once it's stored.
    pub async fn finish_chat_audio(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
    ) -> Result<ChatAudioJob, AppError> {
        self.audio_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_audio(&mut tx, run_id, id).await?;
        let out = one(qa::set_chat_audio_stage(
            &mut *tx,
            &qa::SetChatAudioStageParams {
                stage: AUDIO_STAGE_SAVE.to_owned(),
                checks: None,
                script_path: None,
                method: None,
                id: job.id,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Ends a job at the stage it reached, with why and the log tail.
    pub async fn fail_chat_audio(
        &self,
        ws: Uuid,
        run_id: Uuid,
        id: Uuid,
        reason: &str,
        log: &str,
    ) -> Result<ChatAudioJob, AppError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(AppError::invalid("error", "say what went wrong"));
        }
        let reason: String = reason.chars().take(MAX_VIDEO_ERROR_RUNES).collect();
        let log = tail_bytes(log.trim(), MAX_VIDEO_LOG_BYTES).to_owned();
        self.audio_turn(ws, run_id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let job = lock_running_audio(&mut tx, run_id, id).await?;
        let out = one(qa::fail_chat_audio_job(
            &mut *tx,
            &qa::FailChatAudioJobParams {
                error: Some(reason),
                failure_kind: Some(VIDEO_FAILURE_ERROR.to_owned()),
                error_log: log,
                id: job.id,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    async fn audio_turn(
        &self,
        ws: Uuid,
        run_id: Uuid,
    ) -> Result<(Run, ChatSession, RunTurn), AppError> {
        self.coding_chat_turn(ws, run_id, "audio", "Rendering audio")
            .await
    }

    /// Validates that `run_id` is an active chat turn capable of hosting a
    /// generate_music job. Unlike start_audio, music generation works in
    /// non-coding chats too.
    pub async fn chat_turn_for_music(
        &self,
        ws: Uuid,
        run_id: Uuid,
    ) -> Result<(Run, ChatSession, RunTurn), AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let run = one(q::get_run(&mut *conn, run_id, ws).await)?;
        if !is_chat_purpose(&run.purpose) {
            return Err(AppError::conflict("generate_music only works in a chat"));
        }
        if run.state != "running" {
            return Err(AppError::conflict(
                "generate_music only works while you are answering a message",
            ));
        }
        let Some(chat) = qc::chat_session_for_run(&mut *conn, Some(run.id))
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "this chat run is no longer attached to a chat",
            ));
        };
        let Some(turn) = running_chat_turn(&mut *conn, run.id).await.map_err(db)? else {
            return Err(AppError::conflict(
                "generate_music only works while you are answering a message",
            ));
        };
        Ok((run, chat, turn))
    }
}

/// Locks one of the run's jobs, which must still be running and not being
/// saved (Go `moveChatAudio`'s checks).
async fn lock_running_audio(
    conn: &mut PgConnection,
    run_id: Uuid,
    id: Uuid,
) -> Result<ChatAudioJob, AppError> {
    let Some(job) = qa::lock_chat_audio_job(&mut *conn, id, Some(run_id))
        .await
        .map_err(db)?
    else {
        return Err(AppError::invalid(
            "audio_id",
            "not an audio file from this chat",
        ));
    };
    if job.state != "running" {
        let what = match job.state.as_str() {
            "done" => "finished",
            "failed" => "failed",
            _ => "",
        };
        return Err(AppError::conflict(format!(
            "This audio already {what}; start a new one with start_audio if the person wants another."
        )));
    }
    if job.stage == AUDIO_STAGE_SAVE {
        return Err(AppError::conflict(
            "This audio is being saved; it shows in the chat once it's stored.",
        ));
    }
    Ok(job)
}

/// Trims the one line that says how the audio was made, e.g. "MIDI →
/// FluidSynth (GeneralUser GS)".
fn clean_audio_method(m: &str) -> Result<String, AppError> {
    let m = m.replace('\n', " ").trim().to_owned();
    if m.chars().count() > MAX_AUDIO_METHOD_RUNES {
        return Err(AppError::invalid(
            "method",
            format!("at most {MAX_AUDIO_METHOD_RUNES} characters"),
        ));
    }
    Ok(m)
}

#[cfg(test)]
#[path = "chat_audio_tests.rs"]
mod tests;
