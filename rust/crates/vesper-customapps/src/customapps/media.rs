//! Custom App direct video media downloader and blob storage, ported from
//! `server/internal/customapps/media.go`.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::oneshot;
use url::Url;
use uuid::Uuid;
use vesper_core::blob::Store as BlobStore;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClient, SafeClientOptions, SafeHttpError, safe_client};
use vesper_db::models::CustomAppMedia;

/// Caps one downloaded media file (8 GiB).
pub const DEFAULT_MAX_MEDIA_BYTES: i64 = 8 << 30;
const MEDIA_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const MEDIA_MAX_REDIRECTS: usize = 5;
const MEDIA_PROGRESS_EVERY: Duration = Duration::from_secs(1);

/// Blob key prefix for downloaded videos; excluded from instance exports.
pub const MEDIA_BLOB_PREFIX: &str = "custom-app-media";
const MEDIA_INTERRUPTED_TEXT: &str = "download was interrupted (Vesper restarted); start it again";

pub type MediaBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Narrow blob store trait used by [`Media`]. Implemented for [`BlobStore`].
pub trait MediaBlobs: Send + Sync {
    fn put_bytes(
        &self,
        bucket: String,
        key: String,
        data: Vec<u8>,
        content_type: String,
    ) -> MediaBoxFuture<'_, Result<(), String>>;

    fn put_file(
        &self,
        bucket: String,
        key: String,
        path: std::path::PathBuf,
        size: u64,
        content_type: String,
    ) -> MediaBoxFuture<'_, Result<(), String>>;

    fn delete(&self, bucket: String, key: String) -> MediaBoxFuture<'_, Result<(), String>>;
}

impl MediaBlobs for BlobStore {
    fn put_bytes(
        &self,
        bucket: String,
        key: String,
        data: Vec<u8>,
        content_type: String,
    ) -> MediaBoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let len = data.len() as u64;
            let cursor = std::io::Cursor::new(data);
            self.put(&bucket, &key, cursor, len, &content_type)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn put_file(
        &self,
        bucket: String,
        key: String,
        path: std::path::PathBuf,
        size: u64,
        content_type: String,
    ) -> MediaBoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let file = tokio::fs::File::open(&path)
                .await
                .map_err(|e| e.to_string())?;
            self.put(&bucket, &key, file, size, &content_type)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn delete(&self, bucket: String, key: String) -> MediaBoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.delete(&bucket, &key).await.map_err(|e| e.to_string()) })
    }
}

/// One media download as apps see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: Uuid,
    pub source_url: String,
    pub state: String,
    pub content_type: String,
    pub bytes_done: i64,
    pub bytes_total: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub play_url: String,
    #[serde(skip)]
    pub blob_key: String,
}

impl From<CustomAppMedia> for MediaItem {
    fn from(r: CustomAppMedia) -> Self {
        Self {
            play_url: media_play_url(r.id),
            id: r.id,
            source_url: r.source_url,
            state: r.state,
            content_type: r.content_type,
            bytes_done: r.bytes_done,
            bytes_total: r.bytes_total,
            error: r.error,
            blob_key: r.blob_key,
        }
    }
}

/// Returns the `playVideo` URL for a downloaded file.
pub fn media_play_url(id: Uuid) -> String {
    format!("vesper-media:{id}")
}

fn is_direct_video_type(mt: &str) -> bool {
    matches!(
        mt,
        "video/mp4"
            | "video/webm"
            | "video/quicktime"
            | "video/x-m4v"
            | "video/ogg"
            | "video/x-matroska"
            | "video/mpeg"
    )
}

fn direct_video_ext_type(ext: &str) -> Option<&'static str> {
    match ext {
        ".mp4" => Some("video/mp4"),
        ".m4v" => Some("video/x-m4v"),
        ".webm" => Some("video/webm"),
        ".mov" => Some("video/quicktime"),
        ".ogv" => Some("video/ogg"),
        ".mkv" => Some("video/x-matroska"),
        ".mpg" | ".mpeg" => Some("video/mpeg"),
        _ => None,
    }
}

/// Decides whether a response is a direct video file.
pub fn video_content_type(header: &str, url_path: &str) -> Result<String, AppError> {
    let mt = header
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if is_direct_video_type(&mt) {
        return Ok(mt);
    }
    if mt.contains("mpegurl") || mt == "application/dash+xml" {
        return Err(AppError::invalid(
            "url",
            "streaming playlists (.m3u8/.mpd) aren't supported yet; only direct video files can be downloaded",
        ));
    }
    if mt.is_empty() || mt == "application/octet-stream" || mt == "binary/octet-stream" {
        let ext = Path::new(url_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        if let Some(ct) = direct_video_ext_type(&ext) {
            return Ok(ct.to_string());
        }
    }
    let display = if mt.is_empty() {
        "no content type"
    } else {
        mt.as_str()
    };
    Err(AppError::invalid(
        "url",
        format!(
            "not a direct video file ({display}); only links straight to a video file can be downloaded"
        ),
    ))
}

pub fn check_media_url(u: &Url) -> Result<(), AppError> {
    let scheme = u.scheme();
    if (scheme != "https" && scheme != "http")
        || u.host_str().unwrap_or("").is_empty()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.as_str().len() > 2048
    {
        return Err(AppError::invalid(
            "url",
            "media url must be an http(s) URL without credentials",
        ));
    }
    Ok(())
}

/// Downloads direct video files for custom apps into the blob store.
#[derive(Clone)]
pub struct Media {
    pub pool: PgPool,
    pub blobs: Arc<dyn MediaBlobs>,
    pub bucket: String,
    pub allow_local: bool,
    pub max_bytes: i64,
    active: Arc<Mutex<HashMap<Uuid, oneshot::Sender<()>>>>,
}

impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Media")
            .field("bucket", &self.bucket)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl Media {
    pub fn new(pool: PgPool, blobs: Arc<dyn MediaBlobs>, bucket: impl Into<String>) -> Self {
        Self {
            pool,
            blobs,
            bucket: bucket.into(),
            allow_local: false,
            max_bytes: 0,
            active: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn max_bytes_limit(&self) -> i64 {
        if self.max_bytes > 0 {
            self.max_bytes
        } else {
            DEFAULT_MAX_MEDIA_BYTES
        }
    }

    fn build_client(&self) -> Result<SafeClient, AppError> {
        safe_client(SafeClientOptions {
            allow_local: self.allow_local,
            connect_timeout: Duration::from_secs(10),
            timeout: None,
            lookup: None,
            max_redirects: MEDIA_MAX_REDIRECTS,
            https_only_redirects: false,
        })
        .map_err(AppError::internal)
    }

    /// Checks that `raw_url` serves a direct video file and begins downloading it
    /// in the background.
    pub async fn start(&self, app_id: Uuid, raw_url: &str) -> Result<MediaItem, AppError> {
        let u = Url::parse(raw_url.trim())
            .map_err(|_| AppError::invalid("url", "invalid media url"))?;
        check_media_url(&u)?;

        let client = self.build_client()?;
        let req = reqwest::Request::new(reqwest::Method::GET, u.clone());
        let res = tokio::time::timeout(MEDIA_HEADER_TIMEOUT, client.execute(req))
            .await
            .map_err(|_| AppError::conflict("couldn't fetch media: header timeout"))?
            .map_err(|e| match e {
                SafeHttpError::Blocked(b) => AppError::invalid("url", b.reason),
                other => AppError::conflict(format!("couldn't fetch media: {other}")),
            })?;

        if res.status() != reqwest::StatusCode::OK {
            return Err(AppError::conflict(format!(
                "media server returned HTTP {}",
                res.status().as_u16()
            )));
        }
        let ct_header = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let content_type = video_content_type(ct_header, res.url().path())?;

        let limit = self.max_bytes_limit();
        let total = res.content_length().map(|n| n as i64);
        if let Some(len) = total
            && len > limit
        {
            return Err(AppError::invalid(
                "url",
                format!(
                    "video is {} MB, over the {} MB limit",
                    len >> 20,
                    limit >> 20
                ),
            ));
        }

        let id = Uuid::now_v7();
        let key = format!("{MEDIA_BLOB_PREFIX}/{app_id}/{id}");
        let row: CustomAppMedia = sqlx::query_as(
            "INSERT INTO custom_app_media (id, app_id, source_url, state, blob_key, content_type, bytes_done, bytes_total, error)
             VALUES ($1, $2, $3, 'downloading', $4, $5, 0, $6, '')
             RETURNING id, app_id, source_url, state, blob_key, content_type, bytes_done, bytes_total, error, created_at, updated_at",
        )
        .bind(id)
        .bind(app_id)
        .bind(u.as_str())
        .bind(&key)
        .bind(&content_type)
        .bind(total)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            active.insert(row.id, cancel_tx);
        }

        let this = self.clone();
        let row_clone = row.clone();
        tokio::spawn(async move {
            this.download_task(row_clone, res, cancel_rx).await;
            let mut active = this.active.lock().unwrap_or_else(|e| e.into_inner());
            active.remove(&id);
        });

        Ok(MediaItem::from(row))
    }

    async fn download_task(
        &self,
        row: CustomAppMedia,
        res: reqwest::Response,
        mut cancel_rx: oneshot::Receiver<()>,
    ) {
        let limit = self.max_bytes_limit();
        let counter = Arc::new(AtomicI64::new(0));
        let (prog_stop_tx, mut prog_stop_rx) = oneshot::channel::<()>();

        let pool_prog = self.pool.clone();
        let row_id = row.id;
        let counter_prog = Arc::clone(&counter);
        let prog_handle = tokio::spawn(async move {
            let mut tick = tokio::time::interval(MEDIA_PROGRESS_EVERY);
            loop {
                tokio::select! {
                    _ = &mut prog_stop_rx => break,
                    _ = tick.tick() => {
                        let done = counter_prog.load(Ordering::Relaxed);
                        let _ = sqlx::query(
                            "UPDATE custom_app_media SET bytes_done = $2, updated_at = now() WHERE id = $1"
                        )
                        .bind(row_id)
                        .bind(done)
                        .execute(&pool_prog)
                        .await;
                    }
                }
            }
        });

        let tmp_path = std::env::temp_dir().join(format!("vesper-media-{}", row.id));
        let dl_result: Result<i64, String> = async {
            let mut file = tokio::fs::File::create(&tmp_path)
                .await
                .map_err(|e| e.to_string())?;
            let mut stream = res.bytes_stream();
            let mut written: i64 = 0;
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => {
                        return Err("download canceled".to_string());
                    }
                    chunk = stream.next() => {
                        match chunk {
                            None => break,
                            Some(Err(e)) => return Err(e.to_string()),
                            Some(Ok(bytes)) => {
                                written += bytes.len() as i64;
                                if written > limit {
                                    return Err(format!("video is over the {} MB limit", limit >> 20));
                                }
                                file.write_all(&bytes).await.map_err(|e| e.to_string())?;
                                counter.store(written, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            file.flush().await.map_err(|e| e.to_string())?;
            drop(file);
            self.blobs
                .put_file(
                    self.bucket.clone(),
                    row.blob_key.clone(),
                    tmp_path.clone(),
                    written as u64,
                    row.content_type.clone(),
                )
                .await?;
            Ok(written)
        }
        .await;

        let _ = tokio::fs::remove_file(&tmp_path).await;
        let _ = prog_stop_tx.send(());
        let _ = prog_handle.await;

        match dl_result {
            Err(err_msg) => {
                let _ = self
                    .blobs
                    .delete(self.bucket.clone(), row.blob_key.clone())
                    .await;
                let truncated = truncate_str(&err_msg, 400);
                let _ = sqlx::query(
                    "UPDATE custom_app_media
                     SET state = 'failed', bytes_done = $2, error = $3, updated_at = now()
                     WHERE id = $1",
                )
                .bind(row.id)
                .bind(counter.load(Ordering::Relaxed))
                .bind(truncated)
                .execute(&self.pool)
                .await;
            }
            Ok(written) => {
                let updated = sqlx::query(
                    "UPDATE custom_app_media
                     SET state = 'done', bytes_done = $2, error = '', updated_at = now()
                     WHERE id = $1",
                )
                .bind(row.id)
                .bind(written)
                .execute(&self.pool)
                .await;
                if updated.map(|r| r.rows_affected()).unwrap_or(0) == 0 {
                    let _ = self
                        .blobs
                        .delete(self.bucket.clone(), row.blob_key.clone())
                        .await;
                }
            }
        }
    }

    /// Reports one download. A row left `"downloading"` with no active task is
    /// marked failed as interrupted.
    pub async fn status(&self, app_id: Uuid, id: Uuid) -> Result<MediaItem, AppError> {
        let mut row: CustomAppMedia = sqlx::query_as(
            "SELECT id, app_id, source_url, state, blob_key, content_type, bytes_done, bytes_total, error, created_at, updated_at
             FROM custom_app_media
             WHERE id = $1 AND app_id = $2",
        )
        .bind(id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)?;

        if row.state == "downloading" && !self.is_active(id) {
            sqlx::query(
                "UPDATE custom_app_media
                 SET state = 'failed', error = $2, updated_at = now()
                 WHERE id = $1",
            )
            .bind(id)
            .bind(MEDIA_INTERRUPTED_TEXT)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            let _ = self
                .blobs
                .delete(self.bucket.clone(), row.blob_key.clone())
                .await;
            row.state = "failed".to_string();
            row.error = MEDIA_INTERRUPTED_TEXT.to_string();
        }
        Ok(MediaItem::from(row))
    }

    /// Returns a finished download for serving.
    pub async fn playable(
        &self,
        app_id: Uuid,
        id: Uuid,
    ) -> Result<(MediaItem, String, i64), AppError> {
        let item = self.status(app_id, id).await?;
        if item.state != "done" {
            return Err(AppError::NotFound);
        }
        let key = item.blob_key.clone();
        let size = item.bytes_done;
        Ok((item, key, size))
    }

    /// Stops a download if running and removes the row and blob.
    pub async fn delete(&self, app_id: Uuid, id: Uuid) -> Result<(), AppError> {
        self.cancel(id);
        let key: Option<String> = sqlx::query_scalar(
            "DELETE FROM custom_app_media WHERE id = $1 AND app_id = $2 RETURNING blob_key",
        )
        .bind(id)
        .bind(app_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let key = key.ok_or(AppError::NotFound)?;
        let _ = self.blobs.delete(self.bucket.clone(), key).await;
        Ok(())
    }

    /// Best-effort cleanup when an app is deleted.
    pub async fn forget(&self, rows: &[(Uuid, String)]) {
        for (id, blob_key) in rows {
            self.cancel(*id);
            let _ = self
                .blobs
                .delete(self.bucket.clone(), blob_key.clone())
                .await;
        }
    }

    /// Imports a local video file (e.g. from a Nix job) into the blob store and
    /// registers it as `"done"`.
    pub async fn import_file(
        &self,
        app_id: Uuid,
        source_label: &str,
        file_path: &Path,
    ) -> Result<MediaItem, AppError> {
        let mut f = tokio::fs::File::open(file_path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::NotFound
            } else {
                AppError::internal(e)
            }
        })?;
        let meta = f.metadata().await.map_err(AppError::internal)?;
        if !meta.is_file() {
            return Err(AppError::invalid(
                "path",
                "imported media must be a regular file",
            ));
        }
        let size = meta.len() as i64;
        if size <= 0 {
            return Err(AppError::invalid("path", "video file is empty"));
        }
        let limit = self.max_bytes_limit();
        if size > limit {
            return Err(AppError::invalid(
                "path",
                format!(
                    "video is {} MB, over the {} MB limit",
                    size >> 20,
                    limit >> 20
                ),
            ));
        }

        let mut head = [0u8; 512];
        let n = f.read(&mut head).await.map_err(AppError::internal)?;
        let sniffed = sniff_video_mime(&head[..n]);
        let content_type = video_content_type(sniffed, &file_path.to_string_lossy())?;
        let _ = f.seek(std::io::SeekFrom::Start(0)).await;
        drop(f);

        let id = Uuid::now_v7();
        let key = format!("{MEDIA_BLOB_PREFIX}/{app_id}/{id}");
        self.blobs
            .put_file(
                self.bucket.clone(),
                key.clone(),
                file_path.to_path_buf(),
                size as u64,
                content_type.clone(),
            )
            .await
            .map_err(AppError::internal)?;

        let row: CustomAppMedia = sqlx::query_as(
            "INSERT INTO custom_app_media (id, app_id, source_url, state, blob_key, content_type, bytes_done, bytes_total, error)
             VALUES ($1, $2, $3, 'done', $4, $5, $6, $6, '')
             RETURNING id, app_id, source_url, state, blob_key, content_type, bytes_done, bytes_total, error, created_at, updated_at",
        )
        .bind(id)
        .bind(app_id)
        .bind(source_label)
        .bind(&key)
        .bind(&content_type)
        .bind(size)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(MediaItem::from(row))
    }

    pub fn close(&self) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        for (_, tx) in active.drain() {
            let _ = tx.send(());
        }
    }

    fn is_active(&self, id: Uuid) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
    }

    fn cancel(&self, id: Uuid) {
        if let Some(tx) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            let _ = tx.send(());
        }
    }
}

fn sniff_video_mime(head: &[u8]) -> &'static str {
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return "video/mp4";
    }
    if head.len() >= 4 && head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return "video/webm";
    }
    if head.len() >= 4 && &head[..4] == b"OggS" {
        return "video/ogg";
    }
    "application/octet-stream"
}

fn truncate_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_content_type_validation() {
        assert_eq!(
            video_content_type("video/mp4; charset=binary", "/x").unwrap(),
            "video/mp4"
        );
        assert_eq!(
            video_content_type("application/octet-stream", "/clip.mov").unwrap(),
            "video/quicktime"
        );
        assert!(video_content_type("application/vnd.apple.mpegurl", "/live.m3u8").is_err());
        assert!(video_content_type("text/html", "/page.html").is_err());
    }
}
