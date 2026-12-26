//! Design images: reading an uploaded image, the blob sweep that deletes the
//! ones no design uses any more, and the lookup of the caller's own canvas.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob::{BlobError, Store};
use vesper_core::error::AppError;

/// Caps one uploaded image.
pub const MAX_ASSET_BYTES: usize = 10 << 20;

/// Caps an image's longest side in pixels; the editor downscales larger
/// images before uploading.
const MAX_ASSET_EDGE: u32 = 4096;

/// How long a released image blob waits before the sweep may delete it.
pub const BLOB_SWEEP_DELAY: Duration = Duration::from_secs(3600);

/// Bounds checking and deleting one blob.
const BLOB_SWEEP_KEY_TIMEOUT: Duration = Duration::from_secs(30);

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// One of the person's canvases, with the chat it lives in.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MyCanvas {
    pub id: Uuid,
    pub kind: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub reviewed_seq: i32,
    pub chat_id: Uuid,
    pub chat_title: String,
}

/// Loads one of the person's canvases: `None` when it isn't theirs.
pub async fn get_my_canvas(
    pool: &PgPool,
    id: Uuid,
    ws: Uuid,
    user: Uuid,
) -> Result<Option<MyCanvas>, AppError> {
    sqlx::query_as(
        "SELECT cv.id, cv.kind, cv.title, cv.updated_at, cv.reviewed_seq, c.id AS chat_id, c.title AS chat_title
FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3 AND NOT c.hidden",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(db)
}

/// The inputs for creating a design asset.
#[derive(Debug, Clone)]
pub struct NewAsset {
    pub canvas_id: Uuid,
    pub id: String,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub blob_key: String,
    pub mime: String,
    pub width: i32,
    pub height: i32,
    pub size_bytes: i64,
}

/// Serialises taking a reference to a design image blob with the sweep deleting it.
pub(crate) async fn lock_image_blob(c: &mut sqlx::PgConnection, key: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('deck-blob:' || $1::text, 0))")
        .bind(key)
        .execute(c)
        .await
        .map(|_| ())
}

/// An image checked and ready to store.
#[derive(Debug, Clone)]
pub struct Asset {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
    pub key: String,
}

/// Reads at most [`MAX_ASSET_BYTES`] and checks the bytes are a PNG or JPEG of
/// a sane size, keyed under `designs/{workspace}/{user}/{sha256}`. The type
/// comes from the bytes, never from the client.
pub fn read_asset(r: &mut dyn std::io::Read, ws: Uuid, user: Uuid) -> Result<Asset, AppError> {
    use sha2::{Digest, Sha256};
    let mut b = Vec::new();
    if std::io::Read::take(r, MAX_ASSET_BYTES as u64 + 1)
        .read_to_end(&mut b)
        .is_err()
    {
        return Err(AppError::invalid("file", "couldn't read the upload"));
    }
    if b.is_empty() {
        return Err(AppError::invalid("file", "the file is empty"));
    }
    if b.len() > MAX_ASSET_BYTES {
        return Err(AppError::invalid("file", "images are at most 10 MB"));
    }
    let (mime, dims) = if b.starts_with(&PNG_SIGNATURE) {
        ("image/png", png_dimensions(&b))
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", jpeg_dimensions(&b))
    } else {
        return Err(AppError::invalid("file", "use a PNG or JPEG image"));
    };
    let Some((width, height)) = dims else {
        return Err(AppError::invalid("file", "this image couldn't be read"));
    };
    if width < 1 || height < 1 || width > MAX_ASSET_EDGE || height > MAX_ASSET_EDGE {
        return Err(AppError::invalid(
            "file",
            format!("images are at most {MAX_ASSET_EDGE} pixels on a side"),
        ));
    }
    let key = format!("designs/{ws}/{user}/{}", hex::encode(Sha256::digest(&b)));
    Ok(Asset {
        mime: mime.to_owned(),
        width,
        height,
        bytes: b,
        key,
    })
}

use std::io::Read as _;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Width and height from a PNG's IHDR chunk, checked against its CRC.
fn png_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let ihdr = b.get(8..8 + 8 + 13 + 4)?;
    if ihdr[..4] != 13u32.to_be_bytes() || &ihdr[4..8] != b"IHDR" {
        return None;
    }
    let want = u32::from_be_bytes(ihdr[21..25].try_into().ok()?);
    if crc32(&ihdr[4..21]) != want {
        return None;
    }
    let w = u32::from_be_bytes(ihdr[8..12].try_into().ok()?);
    let h = u32::from_be_bytes(ihdr[12..16].try_into().ok()?);
    Some((w, h))
}

/// Width and height from a JPEG's first start-of-frame marker.
fn jpeg_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        // Skip to the next marker (0xFF, then a non-0xFF, non-zero byte).
        while *b.get(i)? != 0xFF {
            i += 1;
        }
        while *b.get(i)? == 0xFF {
            i += 1;
        }
        let m = *b.get(i)?;
        i += 1;
        match m {
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]));
        if len < 2 {
            return None;
        }
        if matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let seg = b.get(i + 2..i + len)?;
            let h = u32::from(u16::from_be_bytes([*seg.get(1)?, *seg.get(2)?]));
            let w = u32::from(u16::from_be_bytes([*seg.get(3)?, *seg.get(4)?]));
            return Some((w, h));
        }
        i += len;
    }
}

/// Deletes blobs (`blob.Store`).
pub trait BlobDeleter: Send + Sync {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), BlobError>>;
}

impl BlobDeleter for Store {
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> BoxFuture<'a, Result<(), BlobError>> {
        Box::pin(Store::delete(self, bucket, key))
    }
}

/// What [`sweep_blobs`] did: how many blobs it deleted, and what went wrong
/// for the keys it couldn't handle.
#[derive(Debug, Default)]
pub struct SweepOutcome {
    pub deleted: usize,
    pub errors: Vec<String>,
}

/// Deletes up to `limit` image blobs released before `cutoff` that no design
/// uses any more. Deleting a design, its chat (or a failed upload) queues its
/// blobs (a trigger on `design_assets`); a blob a copy or another design still
/// uses is dequeued and kept. A blob whose delete fails stays queued, at the
/// back, for a later sweep. `stop` ends the loop between keys.
pub async fn sweep_blobs(
    pool: &PgPool,
    blobs: &dyn BlobDeleter,
    bucket: &str,
    cutoff: DateTime<Utc>,
    limit: i32,
    stop: &AtomicBool,
) -> Result<SweepOutcome, AppError> {
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT blob_key FROM deck_blob_sweep WHERE queued_at < $1 ORDER BY queued_at, blob_key LIMIT $2",
    )
    .bind(cutoff)
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut out = SweepOutcome::default();
    for key in keys {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        // Bounded, so a hung store can't hold the key's lock (and uploads of
        // that image) or the runner's sweep indefinitely.
        let res = tokio::time::timeout(
            BLOB_SWEEP_KEY_TIMEOUT,
            sweep_one(pool, blobs, bucket, cutoff, &key),
        )
        .await
        .unwrap_or_else(|_| Err("timed out".to_owned()));
        match res {
            Ok(true) => out.deleted += 1,
            Ok(false) => {}
            Err(e) => {
                out.errors.push(format!("{key}: {e}"));
                // Send the key to the back of the queue.
                if let Err(e) =
                    sqlx::query("UPDATE deck_blob_sweep SET queued_at = now() WHERE blob_key = $1")
                        .bind(&key)
                        .execute(pool)
                        .await
                {
                    out.errors.push(e.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// Sweeps one key in a transaction; `true` if its blob was deleted.
async fn sweep_one(
    pool: &PgPool,
    blobs: &dyn BlobDeleter,
    bucket: &str,
    cutoff: DateTime<Utc>,
    key: &str,
) -> Result<bool, String> {
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    lock_image_blob(&mut tx, key)
        .await
        .map_err(|e| e.to_string())?;
    // Dequeues a key that's still due, saying whether any design still uses
    // it.
    let unused: Option<bool> = sqlx::query_scalar(
        "DELETE FROM deck_blob_sweep s WHERE s.blob_key = $1 AND s.queued_at < $2
RETURNING (NOT EXISTS (SELECT 1 FROM design_assets a WHERE a.blob_key = s.blob_key))::boolean AS unused",
    )
    .bind(key)
    .bind(cutoff)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    match unused {
        // Another sweep took it, or it was released again.
        None => return Ok(false),
        // In use: stays dequeued.
        Some(false) => {
            tx.commit().await.map_err(|e| e.to_string())?;
            return Ok(false);
        }
        Some(true) => {}
    }
    // Still holding the lock, so no upload can take the key until the blob is
    // gone; a failure rolls the dequeue back.
    blobs.delete(bucket, key).await.map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests;
