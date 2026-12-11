//! Port of `server/internal/slides/slides.go`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob::{BlobError, Store};
use vesper_core::error::AppError;
use vesper_db::models::{ChatCanvasVersion, ChatCanvase, ChatSession, ChatSpace, DeckAsset};

use crate::canvas::{self, Actor, NewCanvas};
use crate::deck;
use crate::docs::ports::{ChatStarter, StartChatInput};

/// Marks the Slides app's space in `chat_spaces.app`.
pub const APP_NAME: &str = "slides";

/// Reaches every chat the Slides app starts.
pub const SPACE_INSTRUCTIONS: &str = r#"This chat belongs to one slide deck in the person's Slides app: the deck canvas in this chat. They see the deck in an editor and talk to you from a panel beside it. Work on that deck: canvas_read it (the body is the deck JSON), then change it with canvas_patch deck ops (insert_slide, set_slide, move_slide, remove_slide, insert_element, set_element, remove_element, set_theme), never by pasting JSON into your reply.
Slides are 1920x1080 units, origin top-left. Text is paragraphs of runs; a run's size is in units (48 units = 24 pt). Paragraphs may set align (left, center, right, justify) and lineSpacing (0.8 to 3); runs may set bold, italic, underline, strike, color and highlight. Use theme colour names (text, heading, accent, accent2, muted, surface, background) rather than hex, keep text short enough to fit its box (about 6 bullets of under 12 words on a body slide), and leave ids off new slides and elements: the server assigns them. Shape elements (type shape, with fill, stroke, strokeWidth, rotation and text) take a PowerPoint preset name: rect, roundRect, ellipse, triangle, rtTriangle, diamond, pentagon, hexagon, octagon, rightArrow, leftArrow, upArrow, downArrow, chevron, homePlate, wedgeRectCallout, wedgeRoundRectCallout, star5, plus, donut or heart. To style a shape or line, set_element with {"style": name}: filled-accent, filled-accent2, outline-accent, subtle, emphasis or ghost (they use theme colours, so they follow theme changes). A group ({"type": "group", "elements": [...]}) holds two or more elements in slide coordinates so they move and resize together; its frame is their box, setting a group's frame scales them, set_element and remove_element reach elements inside groups by id, and insert_element after an element in a group adds to that group. Groups don't nest or rotate. To switch the deck's theme, set_theme with {"preset": name}: a built-in theme (light, dark, paper, contrast, dusk, ocean, forest, sunset, mono, blueprint) or one the person saved, by its name. Layouts: title, title-body, two-column, three-column, comparison (label and label2 head body and body2), image-right, image-left, image-full (title over a full-bleed image), quote (body is the quote, subtitle the attribution), big-number (title is the stat, subtitle the caption), agenda (numbered body), section, closing, blank; insert_slide with only a layout gets that layout's empty placeholders, which you then fill with set_element. An image placeholder is an empty text element the person fills from the editor; leave it alone. When the person gives an outline (pasted in chat, or "Draft slides from this outline" from the New deck chooser), draft it: one slide per top-level line with its indented lines as that slide's points, inserted after the existing slides in one canvas_patch, choosing the layout that suits each (agenda for a list of topics, big-number for a stat, quote, comparison, three-column, section for a heading alone) and filling every placeholder you keep; don't change or remove existing slides unless asked. Shapes take fillOpacity and strokeOpacity (0 to 1) and dash (dash, dot, dashDot, longDash); lines take strokeOpacity and dash; images take opacity; a shape's fill or a slide's background color may be a gradient {"type":"linear","angle":degrees clockwise from left-to-right,"stops":[colour,colour]}. The person reviews your changes slide by slide before they're kept. Keep replies short, saying what you changed."#;

/// Names a deck started without a title.
pub const UNTITLED_TITLE: &str = "Untitled deck";

/// Caps one uploaded image.
pub const MAX_ASSET_BYTES: usize = 10 << 20;

/// Caps an image's longest side in pixels; the editor downscales larger
/// images before uploading.
pub const MAX_ASSET_EDGE: u32 = 8192;

/// How long a released image blob waits before the sweep may delete it.
pub const BLOB_SWEEP_DELAY: Duration = Duration::from_secs(3600);

/// Bounds checking and deleting one blob.
const BLOB_SWEEP_KEY_TIMEOUT: Duration = Duration::from_secs(30);

const SPACE_COLUMNS: &str = "id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates";
const VERSION_COLUMNS: &str = "id, canvas_id, seq, body, note, author_type, author_id, created_at";
const ASSET_COLUMNS: &str =
    "canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes, created_at";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// One of the person's canvases, with the chat it lives in (Go
/// `store.GetMyCanvasRow`).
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

/// Go `GetMyCanvas`: `None` when the canvas isn't the person's.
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

/// Collapses whitespace and checks the length (Go `CleanTitle`).
pub fn clean_title(title: &str) -> Result<String, AppError> {
    let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        title = UNTITLED_TITLE.to_owned();
    }
    if title.chars().count() > 200 {
        return Err(AppError::invalid("title", "must be at most 200 characters"));
    }
    Ok(title)
}

pub struct Service {
    pub pool: PgPool,
    /// Stand-in for `runs.Service.StartChat`; `None` turns deck creation off.
    pub chats: Option<Arc<dyn ChatStarter>>,
}

impl Service {
    pub fn new(pool: PgPool, chats: Option<Arc<dyn ChatStarter>>) -> Self {
        Self { pool, chats }
    }

    /// The person's Slides space, made the first time it's needed.
    pub async fn ensure_space(&self, ws: Uuid, user: Uuid) -> Result<ChatSpace, AppError> {
        let found: Option<ChatSpace> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SPACE_COLUMNS} FROM chat_spaces WHERE workspace_id = $1 AND user_id = $2 AND app = $3::text"
        )))
        .bind(ws)
        .bind(user)
        .bind(APP_NAME)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if let Some(sp) = found {
            return Ok(sp);
        }
        // ON CONFLICT: two tabs opening the app at once get the same space.
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, instructions, connector_ids, space_memory, app)
VALUES ($1, $2, $3, $4, $5, $6, '{{}}', true, $7::text)
ON CONFLICT (workspace_id, user_id, app) WHERE app IS NOT NULL DO UPDATE SET updated_at = chat_spaces.updated_at
RETURNING {SPACE_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind("Slides")
        .bind("Slide decks you build with the assistant.")
        .bind("violet")
        .bind(SPACE_INSTRUCTIONS)
        .bind(APP_NAME)
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }

    /// Makes a chat in the Slides space holding a deck canvas with `body`.
    async fn start(
        &self,
        ws: Uuid,
        user: Uuid,
        title: &str,
        body: String,
        note: String,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let Some(chats) = self.chats.as_ref() else {
            return Err(AppError::conflict(
                "decks can't be started: no chat service is configured",
            ));
        };
        let sp = self.ensure_space(ws, user).await?;
        let chat = chats
            .start_chat(
                ws,
                user,
                StartChatInput {
                    title: title.to_owned(),
                    space_id: Some(sp.id),
                },
            )
            .await?;
        let (cv, _) = canvas::Service::new(self.pool.clone())
            .create(
                chat.id,
                NewCanvas {
                    kind: canvas::KIND_DECK.to_owned(),
                    title: title.to_owned(),
                    body,
                    note,
                },
                &Actor {
                    kind: "user".to_owned(),
                    id: user,
                },
            )
            .await?;
        Ok((cv, chat))
    }

    /// Starts a deck with one title slide in a built-in theme.
    pub async fn create(
        &self,
        ws: Uuid,
        user: Uuid,
        title: &str,
        theme: &str,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let title = clean_title(title)?;
        let slide_title = if title == UNTITLED_TITLE { "" } else { &title };
        let body = deck::new_deck(slide_title, theme).encode()?;
        self.start(ws, user, &title, body, String::new()).await
    }

    /// Starts a deck from a starter deck ([`deck::STARTERS`]) in a built-in
    /// theme, with fresh ids. An empty title takes the starter's name and keeps
    /// its sample title slide; a title replaces the first slide's title.
    pub async fn create_from_starter(
        &self,
        ws: Uuid,
        user: Uuid,
        starter: &str,
        title: &str,
        theme: &str,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let Some(st) = deck::starter_named(starter) else {
            return Err(AppError::invalid("starter", "is not a starter deck"));
        };
        let mut title = clean_title(title)?;
        let mut slide_title = title.clone();
        if title == UNTITLED_TITLE {
            title = st.name.to_owned();
            slide_title = String::new();
        }
        let d = deck::from_starter(st.key, deck::theme_named(theme), &slide_title)?;
        let body = d.encode()?;
        self.start(
            ws,
            user,
            &title,
            body,
            format!("Started from the {} starter", st.name),
        )
        .await
    }

    /// Copies a deck's current version and its images into a new deck and
    /// chat. Slide and element ids are kept: they only need to be unique
    /// within a deck.
    pub async fn duplicate(
        &self,
        ws: Uuid,
        user: Uuid,
        src: &MyCanvas,
    ) -> Result<(ChatCanvase, ChatSession), AppError> {
        let cur: Option<ChatCanvasVersion> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {VERSION_COLUMNS} FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1"
        )))
        .bind(src.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(cur) = cur else {
            return Err(AppError::not_found());
        };
        let title: String = format!("Copy of {}", src.title).chars().take(200).collect();
        let (cv, chat) = self
            .start(
                ws,
                user,
                &title,
                cur.body,
                format!("Copied from {}", src.title),
            )
            .await?;
        sqlx::query(
            "INSERT INTO deck_assets (canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes)
SELECT $1::uuid, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes FROM deck_assets WHERE canvas_id = $2::uuid",
        )
        .bind(cv.id)
        .bind(src.id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok((cv, chat))
    }

    /// Sets a deck's title. The deck's chat keeps its first title: the app
    /// never shows it, and renaming a chat waits for any running turn.
    pub async fn rename(&self, cv: &MyCanvas, title: &str) -> Result<String, AppError> {
        let title = clean_title(title)?;
        sqlx::query("UPDATE chat_canvases SET title = $1, updated_at = now() WHERE id = $2")
            .bind(&title)
            .bind(cv.id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(title)
    }

    /// Lists an image under a deck, ready for its blob to be written. It holds
    /// the blob's lock while it inserts the row, so a sweep either sees this
    /// reference and keeps the blob, or has deleted the blob before the caller
    /// writes it again.
    pub async fn add_asset(&self, p: NewAsset) -> Result<DeckAsset, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_deck_blob(&mut tx, &p.blob_key).await.map_err(db)?;
        let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO deck_assets (canvas_id, id, workspace_id, user_id, blob_key, mime, width, height, size_bytes)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING {ASSET_COLUMNS}"
        )))
        .bind(p.canvas_id)
        .bind(&p.id)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.blob_key)
        .bind(&p.mime)
        .bind(p.width)
        .bind(p.height)
        .bind(p.size_bytes)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(row)
    }
}

/// The inputs of Go `store.CreateDeckAssetParams`.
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

/// Serialises taking a reference to a deck image blob with the sweep deleting it.
pub(crate) async fn lock_deck_blob(c: &mut sqlx::PgConnection, key: &str) -> sqlx::Result<()> {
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
/// a sane size. The type comes from the bytes, never from the client.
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
    let key = format!("slides/{ws}/{user}/{}", hex::encode(Sha256::digest(&b)));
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

/// Width and height from a PNG's IHDR chunk, checked against its CRC (Go's
/// `png.DecodeConfig` reads no further).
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
/// for the keys it couldn't handle (Go joins these into one error).
#[derive(Debug, Default)]
pub struct SweepOutcome {
    pub deleted: usize,
    pub errors: Vec<String>,
}

/// Deletes up to `limit` image blobs released before `cutoff` that no deck
/// uses any more. Deleting a deck, its chat (or a failed upload) queues its
/// blobs (a trigger on `deck_assets`); a blob a copy or another deck still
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
    lock_deck_blob(&mut tx, key)
        .await
        .map_err(|e| e.to_string())?;
    // Dequeues a key that's still due, saying whether any deck or design
    // still uses it.
    let unused: Option<bool> = sqlx::query_scalar(
        "DELETE FROM deck_blob_sweep s WHERE s.blob_key = $1 AND s.queued_at < $2
RETURNING (NOT EXISTS (SELECT 1 FROM deck_assets a WHERE a.blob_key = s.blob_key)
  AND NOT EXISTS (SELECT 1 FROM design_assets a WHERE a.blob_key = s.blob_key))::boolean AS unused",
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
