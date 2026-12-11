//! Port of `server/internal/wiki/assets.go`: Knowledge assets (attachments):
//! content-addressed uploads, rename, delete, the orphan sweeper, content
//! type sniffing and reading bounded bytes back.
//!
//! Go's sentinel errors (`ErrAssetTooLarge`, `ErrAssetNoFile`,
//! `ErrAttachmentForbidden`) are the variants of [`AssetError`]; everything
//! else is an [`AppError`]. `http.DetectContentType` has no shared Rust port
//! this crate can use, so the `sniff` module below is a private copy of the
//! one in `vesper-runner` (`runs/files.rs`).

use sqlx::{PgConnection, PgPool};
use tokio::io::{AsyncRead, AsyncReadExt};
use uuid::Uuid;
use vesper_core::blob::{self, BlobError};
use vesper_core::error::AppError;
use vesper_db::models::{ChatAttachment, KnowledgeAsset, LibraryItem};

use super::queries::db;
use super::service::Service;

/// Bounds what a persona attaches to a page in one call: it is read into
/// memory, unlike the person's streamed uploads.
pub const PERSONA_ASSET_LIMIT: i64 = 25 << 20;

/// The top-level Obsidian-style folder where Knowledge attachments are
/// organized.
pub const ATTACHMENT_FOLDER: &str = "attachments";

/// Go's sentinel errors for asset reads and edits.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// A Knowledge asset or Library item exceeds the caller's byte limit.
    #[error("asset exceeds size limit")]
    TooLarge,
    /// A Library item has no backing blob (such as a saved link).
    #[error("library item has no file")]
    NoFile,
    /// A non-owner tried to rename or delete a shared attachment.
    #[error("only the uploader can modify this attachment")]
    AttachmentForbidden,
    #[error(transparent)]
    App(#[from] AppError),
}

fn blob_err(e: BlobError) -> AppError {
    match e {
        BlobError::NotFound => AppError::NotFound,
        e => AppError::internal(e),
    }
}

const ASSET_COLUMNS: &str = "id, workspace_id, owner_user_id, content_hash, blob_key, filename, content_type, size_bytes, created_at";

const LIBRARY_COLUMNS: &str = "id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp";

async fn lock_knowledge_blob(conn: &mut PgConnection, key: &str) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('knowledge-blob:' || $1::text,0))")
        .bind(key)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(())
}

async fn clear_deletion(conn: &mut PgConnection, key: &str) -> Result<(), AppError> {
    sqlx::query("DELETE FROM knowledge_asset_deletions WHERE blob_key=$1")
        .bind(key)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(())
}

async fn blob_in_use(conn: &mut PgConnection, key: &str) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM knowledge_assets WHERE blob_key=$1)")
        .bind(key)
        .fetch_one(conn)
        .await
        .map_err(db)
}

/// `GetKnowledgeAsset`: the asset when the viewer owns it or a page they can
/// see references it.
pub(crate) async fn get_knowledge_asset(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
) -> Result<Option<KnowledgeAsset>, AppError> {
    sqlx::query_as::<_, KnowledgeAsset>(sqlx::AssertSqlSafe(format!(
        "SELECT k.{} FROM knowledge_assets k
WHERE k.id=$1 AND k.workspace_id=$2
AND (k.owner_user_id=$3::uuid OR EXISTS (
 SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id=r.version_id JOIN artifacts a ON a.id=v.artifact_id
 WHERE r.asset_id=k.id AND artifact_visible(a.audience,a.owner_user_id,$3::uuid))) FOR KEY SHARE OF k",
        ASSET_COLUMNS.replace(", ", ", k.")
    )))
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `FindKnowledgeAssetByFilename`.
pub(crate) async fn find_knowledge_asset_by_filename(
    conn: &mut PgConnection,
    ws: Uuid,
    filename: &str,
    viewer: Option<Uuid>,
) -> Result<Option<KnowledgeAsset>, AppError> {
    sqlx::query_as::<_, KnowledgeAsset>(sqlx::AssertSqlSafe(format!(
        "SELECT k.{} FROM knowledge_assets k
WHERE k.workspace_id = $1
AND lower(k.filename) = lower($2::text)
AND (k.owner_user_id = $3::uuid OR EXISTS (
 SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id = r.version_id JOIN artifacts a ON a.id = v.artifact_id
 WHERE r.asset_id = k.id AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)))
ORDER BY (k.owner_user_id = $3::uuid) DESC, k.created_at DESC, k.id
LIMIT 1",
        ASSET_COLUMNS.replace(", ", ", k.")
    )))
    .bind(ws)
    .bind(filename)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// `GetLibraryItem`.
pub(crate) async fn get_library_item(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<Option<LibraryItem>, AppError> {
    sqlx::query_as::<_, LibraryItem>(sqlx::AssertSqlSafe(format!(
        "SELECT {LIBRARY_COLUMNS} FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

impl Service {
    /// Content keys are scoped to the uploader. The same lock serializes a
    /// re-upload with deletion of an older, unreferenced object of that hash.
    #[allow(clippy::too_many_arguments)]
    pub async fn store_knowledge_asset(
        &self,
        ws: Uuid,
        user: Uuid,
        hash: &str,
        filename: &str,
        typ: &str,
        size: i64,
        reader: impl AsyncRead + Unpin,
    ) -> Result<KnowledgeAsset, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        let key = format!("knowledge-assets/{ws}/{user}/{hash}");
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_knowledge_blob(&mut tx, &key).await?;
        objects
            .put(&bucket, &key, reader, u64::try_from(size).unwrap_or(0), typ)
            .await
            .map_err(AppError::internal)?;
        let asset = sqlx::query_as::<_, KnowledgeAsset>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO knowledge_assets (workspace_id,owner_user_id,content_hash,blob_key,filename,content_type,size_bytes)
VALUES ($1,$2,$3,$4,$5,$6,$7)
ON CONFLICT (workspace_id,owner_user_id,content_hash) DO UPDATE SET filename=knowledge_assets.filename RETURNING {ASSET_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(hash)
        .bind(&key)
        .bind(filename)
        .bind(typ)
        .bind(size)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        clear_deletion(&mut tx, &key).await?;
        tx.commit().await.map_err(db)?;
        Ok(asset)
    }

    /// Deletion uses persisted tombstones. A database failure or S3 outage
    /// cannot make the sweeper forget an orphan; a concurrent re-upload
    /// cancels deletion.
    pub async fn sweep_knowledge_assets(&self) -> Result<(), AppError> {
        let (objects, bucket) = self.vault_objects()?;
        sqlx::query(
            "WITH orphan AS (
 SELECT k.id FROM knowledge_assets k WHERE k.created_at<now()-interval '24 hours'
 AND NOT EXISTS(SELECT 1 FROM page_asset_refs r WHERE r.asset_id=k.id)
 AND NOT EXISTS(SELECT 1 FROM knowledge_import_files f JOIN knowledge_imports i ON i.id=f.import_id WHERE f.asset_id=k.id AND i.state<>'undone')
 ORDER BY k.created_at LIMIT 100 FOR UPDATE SKIP LOCKED
), removed AS (
 DELETE FROM knowledge_assets k USING orphan o WHERE k.id=o.id
 AND NOT EXISTS(SELECT 1 FROM page_asset_refs r WHERE r.asset_id=k.id)
 RETURNING k.blob_key
)
INSERT INTO knowledge_asset_deletions(blob_key)SELECT blob_key FROM removed ON CONFLICT DO NOTHING",
        )
        .execute(&self.pool)
        .await
        .map_err(db)?;
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT blob_key FROM knowledge_asset_deletions ORDER BY created_at LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        for key in keys {
            let mut tx = self.pool.begin().await.map_err(db)?;
            lock_knowledge_blob(&mut tx, &key).await?;
            if !blob_in_use(&mut tx, &key).await? {
                objects
                    .delete(&bucket, &key)
                    .await
                    .map_err(AppError::internal)?;
            }
            clear_deletion(&mut tx, &key).await?;
            tx.commit().await.map_err(db)?;
        }
        let archives: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id,blob_key FROM knowledge_imports WHERE NOT archive_deleted AND state IN('done','failed','undone') AND updated_at<now()-interval '24 hours' ORDER BY updated_at LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        for (id, key) in archives {
            objects
                .delete(&bucket, &key)
                .await
                .map_err(AppError::internal)?;
            sqlx::query("UPDATE knowledge_imports SET archive_deleted=true WHERE id=$1")
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    /// Renames an attachment owned by `user`. `NotFound` if it does not exist
    /// or is not visible to `user`, `AttachmentForbidden` if visible via a
    /// shared page owned by someone else, and invalid if the filename is.
    pub async fn rename_knowledge_asset(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        filename: &str,
    ) -> Result<KnowledgeAsset, AssetError> {
        let clean = sanitize_attachment_filename(filename);
        if clean.is_empty() {
            return Err(
                AppError::invalid("filename", "must be a valid file name without slashes").into(),
            );
        }
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let existing = get_knowledge_asset(&mut conn, ws, id, Some(user))
            .await?
            .ok_or(AppError::NotFound)?;
        if existing.owner_user_id != user {
            return Err(AssetError::AttachmentForbidden);
        }
        let updated = sqlx::query_as::<_, KnowledgeAsset>(sqlx::AssertSqlSafe(format!(
            "UPDATE knowledge_assets
SET filename = $1
WHERE id = $2
AND workspace_id = $3
AND owner_user_id = $4
RETURNING {ASSET_COLUMNS}"
        )))
        .bind(clean)
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        Ok(updated)
    }

    /// Deletes an attachment owned by `user` and cleans up its backing blob if
    /// no remaining `knowledge_assets` row references that blob key.
    pub async fn delete_knowledge_asset(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<KnowledgeAsset, AssetError> {
        let existing = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            get_knowledge_asset(&mut conn, ws, id, Some(user))
                .await?
                .ok_or(AppError::NotFound)?
        };
        if existing.owner_user_id != user {
            return Err(AssetError::AttachmentForbidden);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_knowledge_blob(&mut tx, &existing.blob_key).await?;
        let deleted = sqlx::query_as::<_, KnowledgeAsset>(sqlx::AssertSqlSafe(format!(
            "DELETE FROM knowledge_assets
WHERE id = $1
AND workspace_id = $2
AND owner_user_id = $3
RETURNING {ASSET_COLUMNS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        sqlx::query(
            "INSERT INTO knowledge_asset_deletions(blob_key) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(&deleted.blob_key)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;

        // Best-effort immediate blob cleanup; any failure stays queued in
        // knowledge_asset_deletions for `sweep_knowledge_assets`.
        if let Ok((objects, bucket)) = self.vault_objects() {
            let _ = cleanup_blob(&self.pool, &objects, &bucket, &deleted.blob_key).await;
        }
        Ok(deleted)
    }

    /// Stores a file a persona made (an SVG, a chart) as one of the person's
    /// Knowledge assets, typed from its content as uploads are.
    pub async fn store_asset_bytes(
        &self,
        ws: Uuid,
        user: Uuid,
        filename: &str,
        data: &[u8],
    ) -> Result<KnowledgeAsset, AppError> {
        use sha2::{Digest, Sha256};
        if data.is_empty() {
            return Err(AppError::invalid("data", "is empty"));
        }
        if data.len() as i64 > PERSONA_ASSET_LIMIT {
            return Err(AppError::invalid(
                "data",
                format!("is over the {} MB limit", PERSONA_ASSET_LIMIT >> 20),
            ));
        }
        let mut filename = go_path_base(&filename.trim().replace('\\', "/"));
        if matches!(filename.as_str(), "." | ".." | "/" | "") {
            filename = "attachment".to_owned();
        }
        let typ = detect_asset_content_type(&filename, &data[..data.len().min(512)]);
        let sum = hex::encode(Sha256::digest(data));
        self.store_knowledge_asset(ws, user, &sum, &filename, &typ, data.len() as i64, data)
            .await
    }

    /// Copies a file the person sent in chat into their Knowledge assets, so a
    /// persona can embed it in a page.
    pub async fn store_attachment_asset(
        &self,
        ws: Uuid,
        user: Uuid,
        attachment: Uuid,
    ) -> Result<KnowledgeAsset, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        let a = sqlx::query_as::<_, ChatAttachment>(
            "SELECT id, workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key, created_at, source FROM chat_attachments WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(attachment)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        if a.message_id.is_none() {
            return Err(AppError::invalid(
                "attachment_id",
                "send this file in chat before attaching it",
            ));
        }
        if a.size_bytes > PERSONA_ASSET_LIMIT {
            return Err(AppError::invalid(
                "attachment_id",
                format!(
                    "is over the {} MB limit; the person can upload it in the Knowledge app",
                    PERSONA_ASSET_LIMIT >> 20
                ),
            ));
        }
        let data = read_limited(&objects, &bucket, &a.blob_key, PERSONA_ASSET_LIMIT + 1).await?;
        self.store_asset_bytes(ws, user, &a.filename, &data).await
    }

    /// Copies a file from the person's Library (such as a persona-generated
    /// PDF) into their Knowledge assets so it can be embedded in a page.
    pub async fn store_library_item_asset(
        &self,
        ws: Uuid,
        user: Uuid,
        item_id: Uuid,
    ) -> Result<KnowledgeAsset, AppError> {
        let (objects, bucket) = self.vault_objects()?;
        let item = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            get_library_item(&mut conn, ws, user, item_id)
                .await?
                .ok_or(AppError::NotFound)?
        };
        if item.blob_key.is_empty() {
            return Err(AppError::invalid(
                "library_item_id",
                "this Library item has no file to attach",
            ));
        }
        if item.size_bytes > PERSONA_ASSET_LIMIT {
            return Err(AppError::invalid(
                "library_item_id",
                format!(
                    "is over the {} MB limit; the person can upload it in the Knowledge app",
                    PERSONA_ASSET_LIMIT >> 20
                ),
            ));
        }
        let data = read_limited(&objects, &bucket, &item.blob_key, PERSONA_ASSET_LIMIT + 1).await?;
        let name = if item.filename.trim().is_empty() {
            item.title.clone()
        } else {
            item.filename.clone()
        };
        self.store_asset_bytes(ws, user, &name, &data).await
    }

    /// Loads a Knowledge attachment's bytes if `viewer` can read it (either
    /// as owner or via a visible Knowledge page referencing it). A
    /// `max_bytes` of zero or less means no limit.
    pub async fn read_knowledge_asset(
        &self,
        ws: Uuid,
        viewer: Uuid,
        id: Uuid,
        max_bytes: i64,
    ) -> Result<(KnowledgeAsset, Vec<u8>), AssetError> {
        let (objects, bucket) = self.vault_objects()?;
        let asset = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            get_knowledge_asset(&mut conn, ws, id, Some(viewer))
                .await?
                .ok_or(AppError::NotFound)?
        };
        if max_bytes > 0 && asset.size_bytes > max_bytes {
            return Err(AssetError::TooLarge);
        }
        let data = read_bounded_object(&objects, &bucket, &asset.blob_key, max_bytes).await?;
        Ok((asset, data))
    }

    /// Loads a Library item's bytes for its owning user. Private Docs and
    /// items belonging to other users are `NotFound`.
    pub async fn read_library_item(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        max_bytes: i64,
    ) -> Result<(LibraryItem, Vec<u8>), AssetError> {
        let (objects, bucket) = self.vault_objects()?;
        let item = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            get_library_item(&mut conn, ws, user, id)
                .await?
                .filter(|i| i.kind != "document")
                .ok_or(AppError::NotFound)?
        };
        if item.blob_key.is_empty() {
            return Err(AssetError::NoFile);
        }
        if max_bytes > 0 && item.size_bytes > max_bytes {
            return Err(AssetError::TooLarge);
        }
        let data = read_bounded_object(&objects, &bucket, &item.blob_key, max_bytes).await?;
        Ok((item, data))
    }
}

async fn cleanup_blob(
    pool: &PgPool,
    objects: &blob::Store,
    bucket: &str,
    key: &str,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await.map_err(db)?;
    lock_knowledge_blob(&mut tx, key).await?;
    if !blob_in_use(&mut tx, key).await? {
        objects
            .delete(bucket, key)
            .await
            .map_err(AppError::internal)?;
    }
    clear_deletion(&mut tx, key).await?;
    tx.commit().await.map_err(db)
}

/// Reads at most `limit` bytes of an object.
async fn read_limited(
    objects: &blob::Store,
    bucket: &str,
    key: &str,
    limit: i64,
) -> Result<Vec<u8>, AppError> {
    let rc = objects.open(bucket, key).await.map_err(blob_err)?;
    let mut data = Vec::new();
    rc.take(u64::try_from(limit).unwrap_or(0))
        .read_to_end(&mut data)
        .await
        .map_err(AppError::internal)?;
    Ok(data)
}

async fn read_bounded_object(
    objects: &blob::Store,
    bucket: &str,
    key: &str,
    max_bytes: i64,
) -> Result<Vec<u8>, AssetError> {
    if max_bytes <= 0 {
        let mut rc = objects.open(bucket, key).await.map_err(blob_err)?;
        let mut data = Vec::new();
        rc.read_to_end(&mut data)
            .await
            .map_err(AppError::internal)?;
        return Ok(data);
    }
    let data = read_limited(objects, bucket, key, max_bytes + 1).await?;
    if data.len() as i64 > max_bytes {
        return Err(AssetError::TooLarge);
    }
    Ok(data)
}

/// Go `path.Base`.
fn go_path_base(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let p = p.trim_end_matches('/');
    if p.is_empty() {
        return "/".to_owned();
    }
    p.rsplit('/').next().unwrap_or(p).to_owned()
}

/// Go `path.Ext`.
fn go_path_ext(p: &str) -> &str {
    for (i, c) in p.char_indices().rev() {
        if c == '/' {
            break;
        }
        if c == '.' {
            return &p[i..];
        }
    }
    ""
}

/// The logical Knowledge path for an attachment inside the top-level
/// attachments folder.
pub fn attachment_folder_path(filename: &str) -> String {
    let mut base = go_path_base(&filename.trim().replace('\\', "/"));
    if matches!(base.as_str(), "." | ".." | "/" | "") {
        base = "attachment".to_owned();
    }
    format!("{ATTACHMENT_FOLDER}/{base}")
}

/// Cleans a user-supplied attachment filename to a safe single path segment,
/// returning an empty string if nothing usable remains.
pub fn sanitize_attachment_filename(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['/', '\\', '\0', '\r', '\n']) {
        return String::new();
    }
    let base = go_path_base(trimmed);
    if matches!(base.as_str(), "." | ".." | "/" | "") {
        return String::new();
    }
    base
}

/// Extracts a candidate attachment filename from an Obsidian-style embed
/// target such as "diagram.png" or "attachments/diagram.png". Empty when the
/// target does not look like a file name (e.g. a note title without an
/// extension or a nested folder path outside `attachments/`).
pub fn attachment_filename_target(target: &str) -> String {
    let mut t = target.trim().replace('\\', "/");
    if t.is_empty() {
        return String::new();
    }
    let prefix = format!("{ATTACHMENT_FOLDER}/");
    if t.to_lowercase().starts_with(&prefix) {
        t = t[prefix.len()..].to_owned();
    }
    if t.contains('/') {
        return String::new();
    }
    let clean = sanitize_attachment_filename(&t);
    if clean.is_empty() || go_path_ext(&clean).is_empty() {
        return String::new();
    }
    clean
}

/// Sniffs a Knowledge asset's MIME type from its leading bytes, preserving SVG
/// detection for `.svg` files and recognizing common container formats that
/// `http.DetectContentType` leaves as octet-stream.
/// Go `http.DetectContentType` on the first 512 bytes.
pub(crate) fn sniff_content_type(head: &[u8]) -> String {
    sniff::detect_content_type(&head[..head.len().min(512)]).to_owned()
}

pub fn detect_asset_content_type(filename: &str, head: &[u8]) -> String {
    let head = &head[..head.len().min(512)];
    let typ = sniff::detect_content_type(head);
    let ext = go_path_ext(filename).to_lowercase();
    if ext == ".svg" && String::from_utf8_lossy(head).contains("<svg") {
        // Sniffing reads an SVG as text; the viewer serves it as a download either way.
        return "image/svg+xml".to_owned();
    }
    if typ == "video/webm" && ext == ".mkv" {
        return "video/x-matroska".to_owned();
    }
    if typ != "application/octet-stream" {
        return typ.to_owned();
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        match &head[8..12] {
            b"avif" | b"avis" => return "image/avif".to_owned(),
            b"heic" | b"heix" | b"hevc" | b"hevx" => return "image/heic".to_owned(),
            b"mif1" | b"msf1" => return "image/heif".to_owned(),
            b"qt  " => return "video/quicktime".to_owned(),
            b"M4A " | b"M4B " => return "audio/mp4".to_owned(),
            b"M4V " | b"mp41" | b"mp42" | b"isom" | b"iso2" | b"avc1" => {
                return "video/mp4".to_owned();
            }
            _ => {}
        }
    }
    if head.starts_with(b"fLaC") {
        return "audio/flac".to_owned();
    }
    if head.starts_with(b"OggS") {
        return if ext == ".opus" {
            "audio/opus"
        } else {
            "audio/ogg"
        }
        .to_owned();
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return "audio/wav".to_owned();
    }
    if head.len() >= 12 && &head[..4] == b"FORM" && matches!(&head[8..12], b"AIFF" | b"AIFC") {
        return "audio/aiff".to_owned();
    }
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return if ext == ".webm" {
            "video/webm"
        } else {
            "video/x-matroska"
        }
        .to_owned();
    }
    if head.starts_with(b"ID3") || (head.len() >= 2 && head[0] == 0xff && (head[1] & 0xe0) == 0xe0)
    {
        return "audio/mpeg".to_owned();
    }
    match ext.as_str() {
        ".mp3" => "audio/mpeg",
        ".m4a" | ".m4b" => "audio/mp4",
        ".aac" => "audio/aac",
        ".wav" => "audio/wav",
        ".aif" | ".aiff" => "audio/aiff",
        ".flac" => "audio/flac",
        ".ogg" => "audio/ogg",
        ".opus" => "audio/opus",
        ".mp4" | ".m4v" => "video/mp4",
        ".mov" => "video/quicktime",
        ".webm" => "video/webm",
        ".mkv" => "video/x-matroska",
        ".heic" => "image/heic",
        ".heif" => "image/heif",
        _ => typ,
    }
    .to_owned()
}

/// Go's `net/http.DetectContentType` (net/http/sniff.go): a private copy of
/// the table in `vesper-runner`'s `runs/files.rs`.
mod sniff {

    enum Sig {
        Html(&'static [u8]),
        Masked {
            mask: &'static [u8],
            pat: &'static [u8],
            skip_ws: bool,
            ct: &'static str,
        },
        Exact(&'static [u8], &'static str),
        Mp4,
        Text,
    }

    const fn masked(mask: &'static [u8], pat: &'static [u8], ct: &'static str) -> Sig {
        Sig::Masked {
            mask,
            pat,
            skip_ws: false,
            ct,
        }
    }

    const SNIFF_SIGNATURES: &[Sig] = &[
    Sig::Html(b"<!DOCTYPE HTML"),
    Sig::Html(b"<HTML"),
    Sig::Html(b"<HEAD"),
    Sig::Html(b"<SCRIPT"),
    Sig::Html(b"<IFRAME"),
    Sig::Html(b"<H1"),
    Sig::Html(b"<DIV"),
    Sig::Html(b"<FONT"),
    Sig::Html(b"<TABLE"),
    Sig::Html(b"<A"),
    Sig::Html(b"<STYLE"),
    Sig::Html(b"<TITLE"),
    Sig::Html(b"<B"),
    Sig::Html(b"<BODY"),
    Sig::Html(b"<BR"),
    Sig::Html(b"<P"),
    Sig::Html(b"<!--"),
    Sig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF",
        pat: b"<?xml",
        skip_ws: true,
        ct: "text/xml; charset=utf-8",
    },
    Sig::Exact(b"%PDF-", "application/pdf"),
    Sig::Exact(b"%!PS-Adobe-", "application/postscript"),
    // UTF BOMs.
    masked(b"\xFF\xFF\x00\x00", b"\xFE\xFF\x00\x00", "text/plain; charset=utf-16be"),
    masked(b"\xFF\xFF\x00\x00", b"\xFF\xFE\x00\x00", "text/plain; charset=utf-16le"),
    masked(b"\xFF\xFF\xFF\x00", b"\xEF\xBB\xBF\x00", "text/plain; charset=utf-8"),
    // Images.
    Sig::Exact(b"\x00\x00\x01\x00", "image/x-icon"),
    Sig::Exact(b"\x00\x00\x02\x00", "image/x-icon"),
    Sig::Exact(b"BM", "image/bmp"),
    Sig::Exact(b"GIF87a", "image/gif"),
    Sig::Exact(b"GIF89a", "image/gif"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WEBPVP",
        "image/webp",
    ),
    Sig::Exact(b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
    Sig::Exact(b"\xFF\xD8\xFF", "image/jpeg"),
    // Audio and video.
    masked(b"\xFF\xFF\xFF\xFF", b".snd", "audio/basic"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"FORM\x00\x00\x00\x00AIFF",
        "audio/aiff",
    ),
    masked(b"\xFF\xFF\xFF", b"ID3", "audio/mpeg"),
    masked(b"\xFF\xFF\xFF\xFF\xFF", b"OggS\x00", "application/ogg"),
    masked(
        b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
        b"MThd\x00\x00\x00\x06",
        "audio/midi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00AVI ",
        "video/avi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WAVE",
        "audio/wave",
    ),
    Sig::Mp4,
    Sig::Exact(b"\x1A\x45\xDF\xA3", "video/webm"),
    // Fonts: 34 NUL bytes then "LP".
    masked(
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xFF\xFF",
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00LP",
        "application/vnd.ms-fontobject",
    ),
    Sig::Exact(b"\x00\x01\x00\x00", "font/ttf"),
    Sig::Exact(b"OTTO", "font/otf"),
    Sig::Exact(b"ttcf", "font/collection"),
    Sig::Exact(b"wOFF", "font/woff"),
    Sig::Exact(b"wOF2", "font/woff2"),
    // Archives.
    Sig::Exact(b"\x1F\x8B\x08", "application/x-gzip"),
    Sig::Exact(b"PK\x03\x04", "application/zip"),
    Sig::Exact(b"Rar!\x1A\x07\x00", "application/x-rar-compressed"),
    Sig::Exact(b"Rar!\x1A\x07\x01\x00", "application/x-rar-compressed"),
    Sig::Exact(b"\x00\x61\x73\x6D", "application/wasm"),
    Sig::Text, // last
];

    impl Sig {
        fn matches(&self, data: &[u8], first_non_ws: usize) -> Option<&'static str> {
            match self {
                Sig::Html(h) => {
                    let data = &data[first_non_ws..];
                    if data.len() < h.len() + 1 {
                        return None;
                    }
                    for (i, &b) in h.iter().enumerate() {
                        let mut db = data[i];
                        if b.is_ascii_uppercase() {
                            db &= 0xDF;
                        }
                        if b != db {
                            return None;
                        }
                    }
                    // The next byte must end the tag.
                    matches!(data[h.len()], b' ' | b'>').then_some("text/html; charset=utf-8")
                }
                Sig::Masked {
                    mask,
                    pat,
                    skip_ws,
                    ct,
                } => {
                    let data = if *skip_ws {
                        &data[first_non_ws..]
                    } else {
                        data
                    };
                    if pat.len() != mask.len() || data.len() < pat.len() {
                        return None;
                    }
                    pat.iter()
                        .zip(mask.iter())
                        .zip(data)
                        .all(|((p, m), d)| d & m == *p)
                        .then_some(*ct)
                }
                Sig::Exact(sig, ct) => data.starts_with(sig).then_some(*ct),
                Sig::Mp4 => {
                    if data.len() < 12 {
                        return None;
                    }
                    let box_size =
                        u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
                    if data.len() < box_size
                        || !box_size.is_multiple_of(4)
                        || &data[4..8] != b"ftyp"
                    {
                        return None;
                    }
                    (8..box_size)
                        .step_by(4)
                        // The four bytes at 12 are the major brand's version.
                        .any(|st| st != 12 && &data[st..st + 3] == b"mp4")
                        .then_some("video/mp4")
                }
                Sig::Text => data[first_non_ws..]
                    .iter()
                    .all(|&b| !matches!(b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F))
                    .then_some("text/plain; charset=utf-8"),
            }
        }
    }

    /// Go's `http.DetectContentType`: the WHATWG sniffing algorithm over at most
    /// the first 512 bytes, falling back to `application/octet-stream`.
    pub(super) fn detect_content_type(data: &[u8]) -> &'static str {
        let data = &data[..data.len().min(512)];
        let first_non_ws = data
            .iter()
            .position(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
            .unwrap_or(data.len());
        SNIFF_SIGNATURES
            .iter()
            .find_map(|sig| sig.matches(data, first_non_ws))
            .unwrap_or("application/octet-stream")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiki::test_support::setup;

    #[test]
    fn detect_asset_content_type_media_formats() {
        let ftyp = |brand: &[u8; 4]| {
            let mut v = vec![0, 0, 0, 0x18, b'f', b't', b'y', b'p'];
            v.extend_from_slice(brand);
            v
        };
        let cases: Vec<(&str, &str, Vec<u8>, &str)> = vec![
            ("heic ftyp", "photo.HEIC", ftyp(b"heic"), "image/heic"),
            ("heif ftyp", "photo.heif", ftyp(b"mif1"), "image/heif"),
            (
                "quicktime mov",
                "clip.mov",
                ftyp(b"qt  "),
                "video/quicktime",
            ),
            ("m4a audio", "voice.m4a", ftyp(b"M4A "), "audio/mp4"),
            ("mp4 video", "demo.mp4", ftyp(b"isom"), "video/mp4"),
            (
                "flac audio",
                "track.flac",
                b"fLaC\0\0\0\x22".to_vec(),
                "audio/flac",
            ),
            (
                "mp3 id3",
                "song.mp3",
                b"ID3\x03\0\0\0\0".to_vec(),
                "audio/mpeg",
            ),
            (
                "webm ebml",
                "clip.webm",
                vec![0x1a, 0x45, 0xdf, 0xa3, 1, 0, 0, 0],
                "video/webm",
            ),
            (
                "mkv ebml",
                "clip.mkv",
                vec![0x1a, 0x45, 0xdf, 0xa3, 1, 0, 0, 0],
                "video/x-matroska",
            ),
            (
                "disguised pdf keeps pdf mime",
                "fake.png",
                b"%PDF-1.7\n".to_vec(),
                "application/pdf",
            ),
            (
                "svg xml",
                "diagram.svg",
                br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#.to_vec(),
                "image/svg+xml",
            ),
        ];
        for (name, filename, head, want) in cases {
            assert_eq!(detect_asset_content_type(filename, &head), want, "{name}");
        }
    }

    #[test]
    fn attachment_folder_path_cases() {
        assert_eq!(attachment_folder_path("photo.png"), "attachments/photo.png");
        assert_eq!(
            attachment_folder_path("../nested\\clip.mov"),
            "attachments/clip.mov"
        );
        assert_eq!(attachment_folder_path("   "), "attachments/attachment");
    }

    #[test]
    fn sanitize_and_target_attachment_filename() {
        assert_eq!(
            sanitize_attachment_filename("  diagram.png "),
            "diagram.png"
        );
        for bad in ["", "   ", ".", "..", "a/b.png", "a\\b.png", "foo\nbar.png"] {
            assert_eq!(sanitize_attachment_filename(bad), "", "{bad:?}");
        }
        assert_eq!(attachment_filename_target("img.png"), "img.png");
        assert_eq!(attachment_filename_target("attachments/img.png"), "img.png");
        assert_eq!(
            attachment_filename_target("Attachments/photo.heic"),
            "photo.heic"
        );
        for non_file in [
            "",
            "Plain Note",
            "Folder/Note.md",
            "attachments/sub/a.png",
            "NoExtension",
        ] {
            assert_eq!(attachment_filename_target(non_file), "", "{non_file:?}");
        }
    }

    #[tokio::test]
    async fn store_rename_delete_sweep_and_read() {
        let Some(e) = setup().await else { return };
        let data = b"hello asset".to_vec();
        let a = e
            .svc
            .store_asset_bytes(e.ws, e.me, "notes.txt", &data)
            .await
            .expect("store");
        assert_eq!(a.filename, "notes.txt");
        assert!(a.content_type.starts_with("text/plain"));
        let (got, bytes) = e
            .svc
            .read_knowledge_asset(e.ws, e.me, a.id, 1024)
            .await
            .expect("read");
        assert_eq!((got.id, bytes), (a.id, data.clone()));
        assert!(matches!(
            e.svc.read_knowledge_asset(e.ws, e.me, a.id, 3).await,
            Err(AssetError::TooLarge)
        ));
        assert!(matches!(
            e.svc.rename_knowledge_asset(e.ws, e.me, a.id, "a/b").await,
            Err(AssetError::App(AppError::Invalid { .. }))
        ));
        let r = e
            .svc
            .rename_knowledge_asset(e.ws, e.me, a.id, "renamed.txt")
            .await
            .expect("rename");
        assert_eq!(r.filename, "renamed.txt");
        let other = Uuid::new_v4();
        assert!(matches!(
            e.svc
                .rename_knowledge_asset(e.ws, other, a.id, "x.txt")
                .await,
            Err(AssetError::App(AppError::NotFound))
        ));

        // An old unreferenced asset is swept: staged, then its blob removed.
        let old = e
            .svc
            .store_asset_bytes(e.ws, e.me, "old.txt", b"old bytes")
            .await
            .expect("store old");
        sqlx::query(
            "UPDATE knowledge_assets SET created_at = now() - interval '2 days' WHERE id = $1",
        )
        .bind(old.id)
        .execute(e.pool())
        .await
        .expect("age");
        e.svc.sweep_knowledge_assets().await.expect("sweep");
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_assets WHERE id = $1")
            .bind(old.id)
            .fetch_one(e.pool())
            .await
            .expect("count");
        assert_eq!(left, 0);
        let (objects, bucket) = e.svc.vault_objects().expect("objects");
        assert!(objects.open(&bucket, &old.blob_key).await.is_err());

        let deleted = e
            .svc
            .delete_knowledge_asset(e.ws, e.me, a.id)
            .await
            .expect("delete");
        assert_eq!(deleted.id, a.id);
        assert!(objects.open(&bucket, &a.blob_key).await.is_err());
        assert!(matches!(
            e.svc.delete_knowledge_asset(e.ws, e.me, a.id).await,
            Err(AssetError::App(AppError::NotFound))
        ));
    }
}
