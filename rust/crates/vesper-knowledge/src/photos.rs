//! The workspace's link-preview cache. A preview is fetched once per URL,
//! its image kept in the blob store, and served to every client from there.
//! The link-preview routes, the composition binder (which warms the direct
//! image URLs a reply composed) and the image proxy read it.
//!
//! Vesper never searches for photos: every picture a reply shows is one the
//! model authored, found through the harness's own web search. This only
//! fetches, checks and caches what the reply names.

use std::sync::Arc;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::models::LinkPreview;

use crate::linkpreview::{Fetcher, Preview, undecodable_image_type};

/// How long a fetch that found nothing waits before another try.
const LINK_PREVIEW_RETRY: chrono::Duration = chrono::Duration::hours(24);
/// Outbound fetches in flight at once, across every open conversation.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("photos: {0}")]
    Db(#[from] sqlx::Error),
    #[error("photos: {0}")]
    Blob(#[from] blob::BlobError),
}

/// Cached previews.
#[derive(Clone)]
pub struct Service {
    pool: PgPool,
    blobs: Option<Arc<blob::Store>>,
    bucket: String,
    fetcher: Arc<Fetcher>,
}

fn blob_key(ws: Uuid, url: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("link-previews/{ws}/{}", hex::encode(Sha256::digest(url)))
}

fn dimensions(row: &LinkPreview) -> Option<(u32, u32)> {
    let w = u32::try_from(row.image_width?).ok()?;
    let h = u32::try_from(row.image_height?).ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

impl Service {
    pub fn new(
        pool: PgPool,
        blobs: Option<Arc<blob::Store>>,
        bucket: String,
        fetcher: Arc<Fetcher>,
    ) -> Self {
        Self {
            pool,
            blobs,
            bucket,
            fetcher,
        }
    }

    /// The stored preview of `url`, fetched the first time.
    pub async fn preview(&self, ws: Uuid, url: &str) -> Result<LinkPreview, Error> {
        let row = sqlx::query_as::<_, LinkPreview>(
            "SELECT * FROM link_previews WHERE workspace_id = $1 AND url = $2",
        )
        .bind(ws)
        .bind(url)
        .fetch_optional(&self.pool)
        .await?;
        // An image Vesper can't decode (an AVIF stored before the fetcher
        // stopped accepting them) shows nothing, so it is retried like a
        // preview without one.
        if let Some(r) = row
            && ((!r.blob_key.is_empty() && !undecodable_image_type(&r.image_type))
                || Utc::now() - r.fetched_at < LINK_PREVIEW_RETRY)
        {
            return self.with_metadata(r).await;
        }
        let p = {
            let _permit = SLOTS.acquire().await;
            self.fetcher.fetch(url).await
        };
        let row = self.store_preview(ws, url, p).await?;
        // The publisher a redirect stood for, and the image itself, are now
        // known under their own URLs too, so a gallery naming them is served
        // from the cache.
        for alias in [&row.final_url, &row.image_source] {
            if !alias.is_empty() && alias != url {
                self.alias_preview(ws, alias, &row).await?;
            }
        }
        Ok(row)
    }

    /// Stores a fetched preview under `url`, image bytes in the blob store.
    async fn store_preview(&self, ws: Uuid, url: &str, p: Preview) -> Result<LinkPreview, Error> {
        let mut key = String::new();
        if let (Some(img), Some(blobs)) = (&p.image, &self.blobs) {
            key = blob_key(ws, url);
            blobs
                .put(
                    &self.bucket,
                    &key,
                    std::io::Cursor::new(img.clone()),
                    img.len() as u64,
                    &p.image_type,
                )
                .await?;
        }
        let (width, height) = p.dimensions.map_or((None, None), |(w, h)| {
            (i32::try_from(w).ok(), i32::try_from(h).ok())
        });
        Ok(sqlx::query_as::<_, LinkPreview>(
            "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, video_id, blob_key, image_type, final_url, image_source, image_width, image_height, image_is_icon) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT (workspace_id, url) DO UPDATE SET kind = EXCLUDED.kind, title = COALESCE(NULLIF(EXCLUDED.title,''),link_previews.title), \
               description = COALESCE(NULLIF(EXCLUDED.description,''),link_previews.description), site = COALESCE(NULLIF(EXCLUDED.site,''),link_previews.site), video_id = COALESCE(NULLIF(EXCLUDED.video_id,''),link_previews.video_id), \
               blob_key = COALESCE(NULLIF(EXCLUDED.blob_key,''),link_previews.blob_key), image_type = COALESCE(NULLIF(EXCLUDED.image_type,''),link_previews.image_type), \
               final_url = COALESCE(NULLIF(EXCLUDED.final_url,''),link_previews.final_url), image_source = COALESCE(NULLIF(EXCLUDED.image_source,''),link_previews.image_source), \
               image_width = COALESCE(EXCLUDED.image_width,link_previews.image_width), image_height = COALESCE(EXCLUDED.image_height,link_previews.image_height), \
               image_is_icon = CASE WHEN EXCLUDED.blob_key = '' THEN link_previews.image_is_icon ELSE EXCLUDED.image_is_icon END, \
               fetched_at = now() \
             RETURNING *",
        )
        .bind(ws)
        .bind(url)
        .bind(p.kind)
        .bind(&p.title)
        .bind(&p.description)
        .bind(&p.site)
        .bind(&p.video_id)
        .bind(&key)
        .bind(&p.image_type)
        .bind(&p.final_url)
        .bind(&p.image_url)
        .bind(width)
        .bind(height)
        .bind(p.image_is_icon)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Records `row`'s preview under another URL it answers for, sharing
    /// the stored image. An existing row for that URL is left alone.
    async fn alias_preview(&self, ws: Uuid, url: &str, row: &LinkPreview) -> Result<(), Error> {
        sqlx::query(
            "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, video_id, blob_key, image_type, final_url, image_source, image_width, image_height, image_is_icon) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT (workspace_id, url) DO NOTHING",
        )
        .bind(ws)
        .bind(url)
        .bind(&row.kind)
        .bind(&row.title)
        .bind(&row.description)
        .bind(&row.site)
        .bind(&row.video_id)
        .bind(&row.blob_key)
        .bind(&row.image_type)
        .bind(&row.final_url)
        .bind(&row.image_source)
        .bind(row.image_width)
        .bind(row.image_height)
        .bind(row.image_is_icon)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Upgrade pre-migration previews from the stored raster without another
    /// web request. This runs inside the same deadline as a fresh preview.
    async fn with_metadata(&self, mut row: LinkPreview) -> Result<LinkPreview, Error> {
        if dimensions(&row).is_some() || row.blob_key.is_empty() {
            return Ok(row);
        }
        let Some(blobs) = &self.blobs else {
            return Ok(row);
        };
        // Backfilling dimensions is optional. A swept legacy image must
        // not turn the entire link-preview list into a 500.
        let mut obj = match blobs.get(&self.bucket, &row.blob_key).await {
            Ok(obj) => obj,
            Err(blob::BlobError::NotFound) => return Ok(row),
            Err(err) => return Err(err.into()),
        };
        let mut bytes = Vec::new();
        if tokio::io::AsyncReadExt::read_to_end(&mut obj.body, &mut bytes)
            .await
            .is_err()
        {
            return Ok(row);
        }
        if let Some((w, h)) = crate::linkpreview::image_dimensions(&bytes) {
            row.image_width = i32::try_from(w).ok();
            row.image_height = i32::try_from(h).ok();
            sqlx::query("UPDATE link_previews SET image_width=$2,image_height=$3 WHERE id=$1")
                .bind(row.id)
                .bind(row.image_width)
                .bind(row.image_height)
                .execute(&self.pool)
                .await?;
        }
        Ok(row)
    }
}

#[cfg(test)]
mod tests;
