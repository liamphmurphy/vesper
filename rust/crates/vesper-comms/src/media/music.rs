//! Music generation job runner (`chat_audio_jobs` + blob store + Library).
//! Ported from `server/internal/media/music.go`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_db::models::ChatAudioJob;

use super::descriptor::Descriptor;
use super::errors::classify_error;
use super::provider::{MusicGenerator, MusicLength, MusicProgress, MusicRequest};
use super::service::{ResolveError, Service};
use super::sniff::{
    AUDIO_STAGE_RENDER, AUDIO_STAGE_SAVE, AudioInfo, MAX_AUDIO_METHOD_RUNES,
    MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_AUDIO_JOBS_PER_TURN, MAX_GENERATED_IMAGE_STORAGE_BYTES,
    MAX_VIDEO_ERROR_RUNES, VIDEO_FAILURE_ERROR, VIDEO_FAILURE_STOPPED, audio_type_from_head,
    read_audio_info,
};

pub const MAX_MUSIC_PROMPT_RUNES: usize = 4000;
pub const MAX_MUSIC_LYRICS_RUNES: usize = 8000;
pub const MAX_MUSIC_TITLE_RUNES: usize = 200;

const MUSIC_JOB_TIMEOUT: Duration = Duration::from_secs(300);
const MUSIC_CLIP_DURATION_MS: i32 = 30_000;
const MUSIC_FULL_DURATION_MS: i32 = 120_000;
const PROGRESS_THROTTLE: Duration = Duration::from_millis(400);

#[allow(clippy::expect_used)]
static UNSAFE_MUSIC_FILENAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("re"));

/// Describes a music generation request in a chat.
#[derive(Debug, Clone)]
pub struct StartChatMusicInput {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    pub lyrics: String,
    pub instrumental: bool,
    pub length: MusicLength,
    pub provider_id: String,
}

#[derive(Default)]
struct RunnerState {
    closed: bool,
    active: HashMap<Uuid, watch::Sender<bool>>,
    tasks: Vec<JoinHandle<()>>,
}

/// Executes music generation jobs against the active [`MusicGenerator`],
/// updates `chat_audio_jobs`, and saves tracks to the blob store and Library.
#[derive(Clone)]
pub struct MusicRunner {
    pub service: Service,
    pub pool: PgPool,
    pub blobs: Option<Arc<blob::Store>>,
    pub bucket: String,
    state: Arc<Mutex<RunnerState>>,
}

impl MusicRunner {
    pub fn new(
        service: Service,
        pool: PgPool,
        blobs: Option<Arc<blob::Store>>,
        bucket: impl Into<String>,
    ) -> Self {
        Self {
            service,
            pool,
            blobs,
            bucket: bucket.into(),
            state: Arc::new(Mutex::new(RunnerState::default())),
        }
    }

    /// Cancels any in-flight music jobs and waits for their background tasks to
    /// finish.
    pub async fn close(&self) {
        let (cancels, tasks) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            let cancels: Vec<watch::Sender<bool>> = st.active.values().cloned().collect();
            let tasks = std::mem::take(&mut st.tasks);
            (cancels, tasks)
        };
        for tx in cancels {
            let _ = tx.send(true);
        }
        for handle in tasks {
            let _ = handle.await;
        }
    }

    /// Validates input, creates the `chat_audio_jobs` row, and runs generation
    /// in a background task tracked until [`Self::close`].
    pub async fn start_async(&self, input: StartChatMusicInput) -> Result<ChatAudioJob, AppError> {
        let (job, generator, desc, req) = self.prepare_job(&input).await?;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        if !self.track(job.id, cancel_tx) {
            if let Ok(failed) =
                fail_music_audio_job(&self.pool, job.id, "Stopped.", VIDEO_FAILURE_STOPPED, "")
                    .await
            {
                return Ok(failed);
            }
            return Ok(job);
        }

        let runner = self.clone();
        let job_bg = job.clone();
        let handle = tokio::spawn(async move {
            let _ = runner
                .execute_job(job_bg.clone(), generator, desc, req, cancel_rx)
                .await;
            runner.untrack(job_bg.id);
        });
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.tasks.push(handle);
        }
        Ok(job)
    }

    /// Validates input, creates the job row, and executes generation
    /// synchronously (honoring [`Self::stop_job`] cancellation).
    pub async fn run_sync(&self, input: StartChatMusicInput) -> Result<ChatAudioJob, AppError> {
        let (job, generator, desc, req) = self.prepare_job(&input).await?;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        if !self.track(job.id, cancel_tx) {
            let _ = fail_music_audio_job(&self.pool, job.id, "Stopped.", VIDEO_FAILURE_STOPPED, "")
                .await;
            return Err(AppError::conflict(
                "music generation stopped because the server is shutting down",
            ));
        }
        let res = self
            .execute_job(job.clone(), generator, desc, req, cancel_rx)
            .await;
        self.untrack(job.id);
        res
    }

    /// Cancels an in-flight music job and marks it stopped.
    pub async fn stop_job(
        &self,
        ws: Uuid,
        chat_id: Uuid,
        job_id: Uuid,
    ) -> Result<ChatAudioJob, AppError> {
        let job = sqlx::query_as::<_, ChatAudioJob>(
            "SELECT * FROM chat_audio_jobs WHERE id = $1 AND workspace_id = $2",
        )
        .bind(job_id)
        .bind(ws)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let Some(job) = job else {
            return Err(AppError::NotFound);
        };
        if job.chat_id != Some(chat_id) {
            return Err(AppError::NotFound);
        }
        if job.state != "running" {
            return Ok(job);
        }
        if job.source_kind != "music" {
            return Err(AppError::conflict(
                "Stop this audio by stopping the chat turn.",
            ));
        }

        let cancel = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active.get(&job_id).cloned()
        };
        if let Some(tx) = cancel {
            let _ = tx.send(true);
        }

        match fail_music_audio_job(&self.pool, job_id, "Stopped.", VIDEO_FAILURE_STOPPED, "").await
        {
            Ok(stopped) => Ok(stopped),
            Err(AppError::NotFound) => sqlx::query_as::<_, ChatAudioJob>(
                "SELECT * FROM chat_audio_jobs WHERE id = $1 AND workspace_id = $2",
            )
            .bind(job_id)
            .bind(ws)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal),
            Err(e) => Err(e),
        }
    }

    async fn prepare_job(
        &self,
        input: &StartChatMusicInput,
    ) -> Result<
        (
            ChatAudioJob,
            Arc<dyn MusicGenerator>,
            Descriptor,
            MusicRequest,
        ),
        AppError,
    > {
        if self.blobs.is_none() || self.bucket.is_empty() {
            return Err(AppError::conflict(
                "Vesper has no storage configured for audio.",
            ));
        }

        let prompt = input.prompt.trim();
        let prompt_len = prompt.chars().count();
        if !(1..=MAX_MUSIC_PROMPT_RUNES).contains(&prompt_len) {
            return Err(AppError::invalid(
                "prompt",
                format!("provide 1–{MAX_MUSIC_PROMPT_RUNES} characters"),
            ));
        }
        let lyrics = if input.instrumental {
            String::new()
        } else {
            let l = input.lyrics.trim();
            if l.chars().count() > MAX_MUSIC_LYRICS_RUNES {
                return Err(AppError::invalid(
                    "lyrics",
                    format!("at most {MAX_MUSIC_LYRICS_RUNES} characters"),
                ));
            }
            l.to_owned()
        };

        let planned_ms = match input.length {
            MusicLength::Clip => MUSIC_CLIP_DURATION_MS,
            MusicLength::Full => MUSIC_FULL_DURATION_MS,
        };

        let mut title = input.title.replace('\n', " ").trim().to_owned();
        if title.is_empty() {
            title = derive_music_title(prompt);
        }
        if title.chars().count() > MAX_MUSIC_TITLE_RUNES {
            return Err(AppError::invalid(
                "title",
                format!("at most {MAX_MUSIC_TITLE_RUNES} characters"),
            ));
        }

        let (generator, desc) = self
            .service
            .resolve_music(input.workspace_id, &input.provider_id)
            .await
            .map_err(|e| match e {
                ResolveError::App(ae) => ae,
                ResolveError::Provider(pe) => AppError::conflict(pe.to_string()),
            })?;

        let method: String = desc.label.chars().take(MAX_AUDIO_METHOD_RUNES).collect();
        let stage_note = format!("Queued for {method}…");

        let job = if let (Some(run_id), Some(turn_id)) = (input.run_id, input.turn_id) {
            let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
            let _ = sqlx::query(
                "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
            )
            .bind(input.chat_id)
            .bind(input.workspace_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*)::bigint FROM chat_audio_jobs WHERE run_id = $1 AND turn_id = $2",
            )
            .bind(run_id)
            .bind(turn_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            if count >= MAX_CHAT_AUDIO_JOBS_PER_TURN {
                return Err(AppError::conflict(format!(
                    "You can generate at most {MAX_CHAT_AUDIO_JOBS_PER_TURN} audio tracks in one reply; tell the person to ask again for more."
                )));
            }
            let job = insert_music_audio_job(
                &mut *tx,
                input,
                &title,
                planned_ms,
                &method,
                &stage_note,
                &desc.id,
                prompt,
                &lyrics,
            )
            .await?;
            tx.commit().await.map_err(AppError::internal)?;
            job
        } else {
            insert_music_audio_job(
                &self.pool,
                input,
                &title,
                planned_ms,
                &method,
                &stage_note,
                &desc.id,
                prompt,
                &lyrics,
            )
            .await?
        };

        let req = MusicRequest {
            title,
            prompt: prompt.to_owned(),
            lyrics,
            instrumental: input.instrumental,
            length: input.length,
            duration_sec: 0,
            model: String::new(),
        };
        Ok((job, generator, desc, req))
    }

    async fn execute_job(
        &self,
        job: ChatAudioJob,
        generator: Arc<dyn MusicGenerator>,
        desc: Descriptor,
        req: MusicRequest,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<ChatAudioJob, AppError> {
        let _ = sqlx::query(
            "UPDATE chat_audio_jobs SET stage = $2, percent = $3, stage_note = $4, updated_at = now()
             WHERE id = $1 AND state = 'running'",
        )
        .bind(job.id)
        .bind(AUDIO_STAGE_RENDER)
        .bind(15i32)
        .bind(format!("Generating with {}…", desc.label))
        .execute(&self.pool)
        .await;

        let progress_state = Arc::new(Mutex::new((15i32, Instant::now())));
        let pool_prog = self.pool.clone();
        let job_id = job.id;
        let desc_label = desc.label.clone();
        let on_progress = Arc::new(move |p: MusicProgress| {
            let pct = p.percent.clamp(15, 85);
            let note = if p.note.trim().is_empty() {
                format!("Generating with {desc_label}…")
            } else {
                p.note.trim().to_owned()
            };
            {
                let mut st = progress_state.lock().unwrap_or_else(|e| e.into_inner());
                if pct <= st.0 || st.1.elapsed() < PROGRESS_THROTTLE {
                    return;
                }
                st.0 = pct;
                st.1 = Instant::now();
            }
            let pool = pool_prog.clone();
            tokio::spawn(async move {
                let _ = sqlx::query(
                    "UPDATE chat_audio_jobs SET percent = $2, stage_note = $3, updated_at = now()
                     WHERE id = $1 AND state = 'running'",
                )
                .bind(job_id)
                .bind(pct)
                .bind(note)
                .execute(&pool)
                .await;
            });
        });

        let gen_fut = generator.generate_music(req, Some(on_progress));
        let clip = tokio::select! {
            biased;
            _ = wait_cancelled(&mut cancel_rx) => {
                let failed = self.record_failure(&job, None, true).await;
                return Ok(failed);
            }
            res = tokio::time::timeout(MUSIC_JOB_TIMEOUT, gen_fut) => {
                match res {
                    Ok(Ok(c)) => c,
                    Ok(Err(e)) => {
                        let failed = self.record_failure(&job, Some(&e), false).await;
                        return Err(AppError::internal(format!("music generation failed: {e} (state={})", failed.state)));
                    }
                    Err(_) => {
                        let pe = super::errors::ProviderError::unavailable("Music generation timed out.");
                        let _ = self.record_failure(&job, Some(&pe), false).await;
                        return Err(AppError::internal(pe));
                    }
                }
            }
        };

        if *cancel_rx.borrow() {
            let failed = self.record_failure(&job, None, true).await;
            return Ok(failed);
        }

        let size = clip.data.len();
        if size == 0 || size > MAX_CHAT_ATTACHMENT_BYTES {
            let msg = format!("generated audio size {size} is invalid");
            let _ = self.record_failure_msg(&job, &msg, false).await;
            return Err(AppError::internal(msg));
        }

        let stored: i64 = sqlx::query_scalar(
            "SELECT COALESCE(sum(size_bytes), 0)::bigint FROM (
               SELECT blob_key, size_bytes FROM chat_attachments WHERE workspace_id = $1 AND user_id = $2 AND source = 'generated'
               UNION
               SELECT blob_key, size_bytes FROM library_items WHERE workspace_id = $1 AND user_id = $2
               UNION
               SELECT i.blob_key, i.size_bytes FROM workflow_step_images i JOIN workflow_runs r ON r.id = i.run_id WHERE r.workspace_id = $1 AND r.user_id = $2
             ) stored",
        )
        .bind(job.workspace_id)
        .bind(job.user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let size_i64 = i64::try_from(size).map_err(AppError::internal)?;
        if stored + size_i64 > MAX_GENERATED_IMAGE_STORAGE_BYTES {
            let msg = "Library storage is full (1 GB), so the track couldn't be saved.";
            let _ = self.record_failure_msg(&job, msg, false).await;
            return Err(AppError::conflict(msg));
        }

        let _ = sqlx::query(
            "UPDATE chat_audio_jobs SET stage = $2, percent = $3, stage_note = $4, updated_at = now()
             WHERE id = $1 AND state = 'running'",
        )
        .bind(job.id)
        .bind(AUDIO_STAGE_SAVE)
        .bind(90i32)
        .bind("Saving to Library…")
        .execute(&self.pool)
        .await;

        let ext = normalize_ext(&clip.filename_ext, &clip.data);
        let filename = music_filename(&job.title, ext);
        let info = read_audio_info(&filename, &clip.data).unwrap_or_else(|_| AudioInfo {
            content_type: if clip.content_type.is_empty() {
                "audio/mpeg".to_owned()
            } else {
                clip.content_type.clone()
            },
            duration_ms: clip.duration_ms,
            peaks: None,
            codec: String::new(),
        });
        let duration = if info.duration_ms > 0 {
            info.duration_ms
        } else if clip.duration_ms > 0 {
            clip.duration_ms
        } else {
            job.duration_ms
        };

        let short_id = &Uuid::new_v4().to_string()[..8];
        let key = format!(
            "chat-audio/{}/{}/music-{short_id}{ext}",
            job.workspace_id, job.id
        );
        let Some(blobs) = &self.blobs else {
            return Err(AppError::conflict(
                "Vesper has no storage configured for audio.",
            ));
        };
        if let Err(e) = blobs
            .put(
                &self.bucket,
                &key,
                clip.data.as_slice(),
                size as u64,
                &info.content_type,
            )
            .await
        {
            let msg = format!("store music audio: {e}");
            let _ = self.record_failure_msg(&job, &msg, false).await;
            return Err(AppError::internal(msg));
        }

        let finish_res: Result<ChatAudioJob, AppError> = async {
            let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
            let cur = sqlx::query_as::<_, ChatAudioJob>(
                "SELECT * FROM chat_audio_jobs WHERE id = $1 AND workspace_id = $2",
            )
            .bind(job.id)
            .bind(job.workspace_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            let lib_id: Option<Uuid> = if cur.chat_id.is_some() {
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO library_items (
                        workspace_id, user_id, kind, title, filename, content_type,
                        size_bytes, blob_key, source, chat_id, message_id, persona_id,
                        duration_ms, peaks, method
                     ) VALUES ($1, $2, 'audio', $3, $4, $5, $6, $7, 'generated', $8, $9, $10, $11, $12, $13)
                     RETURNING id",
                )
                .bind(job.workspace_id)
                .bind(job.user_id)
                .bind(&job.title)
                .bind(&filename)
                .bind(&info.content_type)
                .bind(size_i64)
                .bind(&key)
                .bind(cur.chat_id)
                .bind(cur.message_id)
                .bind(cur.persona_id)
                .bind(duration)
                .bind(info.peaks.as_deref())
                .bind(&job.method)
                .fetch_one(&mut *tx)
                .await
                .map_err(AppError::internal)?;
                Some(id)
            } else {
                None
            };

            let finished = sqlx::query_as::<_, ChatAudioJob>(
                "UPDATE chat_audio_jobs
                 SET state = 'done', percent = 100, output_blob_key = $2, output_filename = $3,
                     output_content_type = $4, output_size_bytes = $5, output_duration_ms = $6,
                     library_item_id = $7, updated_at = now(), finished_at = now()
                 WHERE id = $1 AND state = 'running'
                 RETURNING *",
            )
            .bind(job.id)
            .bind(&key)
            .bind(&filename)
            .bind(&info.content_type)
            .bind(size_i64)
            .bind(duration)
            .bind(lib_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            tx.commit().await.map_err(AppError::internal)?;
            Ok(finished)
        }
        .await;

        match finish_res {
            Ok(finished) => Ok(finished),
            Err(e) => {
                let _ = blobs.delete(&self.bucket, &key).await;
                let _ = self.record_failure_msg(&job, &e.to_string(), false).await;
                Err(e)
            }
        }
    }

    async fn record_failure(
        &self,
        job: &ChatAudioJob,
        err: Option<&(dyn std::error::Error + Send + Sync + 'static)>,
        cancelled: bool,
    ) -> ChatAudioJob {
        let (reason, failure_kind, error_kind) = if cancelled {
            ("Stopped.".to_owned(), VIDEO_FAILURE_STOPPED, String::new())
        } else if let Some(e) = err {
            let (k, msg) = classify_error(e);
            (msg, VIDEO_FAILURE_ERROR, k.as_str().to_owned())
        } else {
            (
                "Music generation failed.".to_owned(),
                VIDEO_FAILURE_ERROR,
                "error".to_owned(),
            )
        };
        let reason: String = reason.chars().take(MAX_VIDEO_ERROR_RUNES).collect();
        fail_music_audio_job(&self.pool, job.id, &reason, failure_kind, &error_kind)
            .await
            .unwrap_or_else(|_| job.clone())
    }

    async fn record_failure_msg(
        &self,
        job: &ChatAudioJob,
        msg: &str,
        cancelled: bool,
    ) -> ChatAudioJob {
        let pe = super::errors::ProviderError::new("", super::errors::ErrorKind::Unknown, msg);
        self.record_failure(job, Some(&pe), cancelled).await
    }

    fn track(&self, id: Uuid, cancel: watch::Sender<bool>) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return false;
        }
        st.active.insert(id, cancel);
        true
    }

    fn untrack(&self, id: Uuid) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active.remove(&id);
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_music_audio_job<'e, E>(
    exec: E,
    input: &StartChatMusicInput,
    title: &str,
    planned_ms: i32,
    method: &str,
    stage_note: &str,
    provider_id: &str,
    prompt: &str,
    lyrics: &str,
) -> Result<ChatAudioJob, AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_as::<_, ChatAudioJob>(
        "INSERT INTO chat_audio_jobs (
           workspace_id, user_id, chat_id, run_id, turn_id, persona_id,
           title, duration_ms, method, stage, stage_note,
           source_kind, provider_id, prompt, lyrics, instrumental
         )
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'compose', $10, 'music', $11, $12, $13, $14)
         RETURNING *",
    )
    .bind(input.workspace_id)
    .bind(input.user_id)
    .bind(input.chat_id)
    .bind(input.run_id)
    .bind(input.turn_id)
    .bind(input.persona_id)
    .bind(title)
    .bind(planned_ms)
    .bind(method)
    .bind(stage_note)
    .bind(provider_id)
    .bind(prompt)
    .bind(lyrics)
    .bind(input.instrumental)
    .fetch_one(exec)
    .await
    .map_err(AppError::internal)
}

async fn fail_music_audio_job(
    pool: &PgPool,
    id: Uuid,
    error: &str,
    failure_kind: &str,
    error_kind: &str,
) -> Result<ChatAudioJob, AppError> {
    sqlx::query_as::<_, ChatAudioJob>(
        "UPDATE chat_audio_jobs
         SET state = 'failed', error = $2, failure_kind = $3, error_kind = $4,
             updated_at = now(), finished_at = now()
         WHERE id = $1 AND state = 'running'
         RETURNING *",
    )
    .bind(id)
    .bind(error)
    .bind(failure_kind)
    .bind(error_kind)
    .fetch_optional(pool)
    .await
    .map_err(AppError::internal)?
    .ok_or(AppError::NotFound)
}

fn derive_music_title(prompt: &str) -> String {
    let clean: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() > 60 {
        let prefix: String = chars[..57].iter().collect();
        return format!("{}…", prefix.trim());
    }
    if clean.is_empty() {
        "Generated music".to_owned()
    } else {
        clean
    }
}

fn normalize_ext(ext: &str, data: &[u8]) -> &'static str {
    match ext.trim().to_ascii_lowercase().as_str() {
        ".wav" => ".wav",
        ".mp3" => ".mp3",
        ".ogg" => ".ogg",
        ".m4a" => ".m4a",
        _ => match audio_type_from_head(data) {
            "audio/wav" => ".wav",
            "audio/ogg" => ".ogg",
            "audio/mp4" => ".m4a",
            _ => ".mp3",
        },
    }
}

fn music_filename(title: &str, ext: &str) -> String {
    let lower = title.to_ascii_lowercase();
    let replaced = UNSAFE_MUSIC_FILENAME.replace_all(&lower, "-");
    let mut s = replaced.trim_matches('-').to_owned();
    if s.len() > 80 {
        s = s[..80].trim_end_matches('-').to_owned();
    }
    if s.is_empty() {
        s = "music".to_owned();
    }
    format!("{s}{ext}")
}
