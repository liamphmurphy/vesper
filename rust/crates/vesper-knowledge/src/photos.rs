//! The control plane's photo pass. Given a plan (what kind of picture the
//! question wants), the pages a reply cites or a tool was handed, and what
//! the conversation already showed, it fetches every candidate at once,
//! keeps the ones the shared plan accepts, and returns them ranked with the
//! fingerprints a later turn needs to avoid repeating them.
//!
//! Every harness reaches this through the same two doors: the `find_photos`
//! MCP tool while a turn runs, and the settlement pass once it has replied.
//! Neither depends on what the model can fetch or inspect itself.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::models::LinkPreview;
use vesper_proto::photos::{Plan, Seen, TopicImageCandidate, display_domain};
use vesper_proto::subject::Subject;

use crate::linkpreview::commons::{CommonsPhoto, Credit, MAX_SEARCH_RESULTS, SearchUnavailable};
use crate::linkpreview::{Fetcher, KIND_IMAGE, Preview};

/// How long a fetch that found nothing waits before another try.
const LINK_PREVIEW_RETRY: chrono::Duration = chrono::Duration::hours(24);
/// A Commons lookup that found nothing is retried sooner: the archive and
/// the question's wording both change.
const COMMONS_RETRY: chrono::Duration = chrono::Duration::minutes(5);
/// Pages one request may resolve.
pub const MAX_CANDIDATE_URLS: usize = 12;
/// Commons files downloaded beyond the plan's limit, so a thumbnail that
/// fails to decode doesn't leave a gap.
const COMMONS_SPARE: usize = 2;
/// Outbound fetches in flight at once, across every open conversation.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("photos: {0}")]
    Db(#[from] sqlx::Error),
    #[error("photos: {0}")]
    Blob(#[from] blob::BlobError),
}

/// Cached previews and the photo pass over them.
#[derive(Clone)]
pub struct Service {
    pool: PgPool,
    blobs: Option<Arc<blob::Store>>,
    bucket: String,
    fetcher: Arc<Fetcher>,
}

/// A page or image URL a reply cited or a tool was handed, with the caption
/// its author gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// A tool result is only reusable for the same workspace and publisher.
    pub preview_id: Option<Uuid>,
    pub url: String,
    pub caption: Option<String>,
}

/// Extract authored gallery items without interpreting examples inside code.
pub fn gallery_candidates(markdown: &str) -> Vec<Candidate> {
    let lines: Vec<_> = markdown.lines().collect();
    let mut out = Vec::new();
    crate::linkpreview::each_fence(&lines, |info, start, end| {
        if !info[0].eq_ignore_ascii_case("gallery") {
            return;
        }
        let Ok(spec) = serde_json::from_str::<Value>(&lines[start + 1..end].join("\n")) else {
            return;
        };
        for item in spec["items"].as_array().into_iter().flatten() {
            let caption = item["caption"]
                .as_str()
                .or_else(|| item["title"].as_str())
                .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|c| !c.is_empty());
            let preview_id = item["preview_id"].as_str().and_then(|v| v.parse().ok());
            for key in ["image", "url"] {
                if let Some(url) = item[key].as_str() {
                    out.push(Candidate {
                        preview_id,
                        url: url.trim().to_owned(),
                        caption: caption.clone(),
                    });
                }
            }
        }
    });
    out
}

/// One photo pass.
#[derive(Debug, Clone)]
pub struct Request {
    pub workspace_id: Uuid,
    pub plan: Plan,
    /// The named subject, for the identity-checked portrait a profile wants.
    pub subject: Option<Subject>,
    /// Words to search Commons with; `None` skips the archive.
    pub search: Option<String>,
    pub candidates: Vec<Candidate>,
    /// Photos the conversation already showed.
    pub history: Vec<Seen>,
    /// Keep the candidates' own order (an author's numbered gallery) rather
    /// than the ranking.
    pub keep_order: bool,
    /// How long the whole pass may take; slow sources are left out.
    pub budget: Duration,
}

/// A photo the pass chose, as stored on the reply and shown by clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Photo {
    pub preview_id: Uuid,
    /// The authenticated Vesper route that serves the pixels.
    pub image_url: String,
    /// The page the photo stands for: the publisher's article or the Commons
    /// file page.
    pub page_url: String,
    /// The public image URL, for a gallery fence an agent pastes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_source: String,
    pub caption: String,
    /// Who to credit: a publisher's domain, or a Commons author and license.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<Credit>,
    pub width: u32,
    pub height: u32,
    /// The subject's introduction portrait rather than a topic photo.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub profile: bool,
    pub seen: Seen,
}

/// What the pass stored on a reply. `items` is empty when it ran and chose
/// nothing, which clients must distinguish from a reply it never reached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    pub v: u8,
    pub items: Vec<Photo>,
    /// The Commons search was asked and could not answer, so `items` may
    /// be missing photos that exist. Only ever stored when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

impl Resolved {
    pub const VERSION: u8 = 1;

    pub fn new(items: Vec<Photo>) -> Self {
        Self {
            v: Self::VERSION,
            items,
            unavailable: false,
        }
    }

    /// The photos earlier replies showed, from their stored payloads.
    pub fn history(payloads: &[Value]) -> Vec<Seen> {
        payloads
            .iter()
            .filter_map(|p| serde_json::from_value::<Resolved>(p.clone()).ok())
            .flat_map(|r| r.items.into_iter().map(|p| p.seen))
            .collect()
    }
}

/// The Vesper route that serves a stored preview image.
pub fn image_route(id: Uuid) -> String {
    format!("/api/v1/link-previews/{id}/image")
}

/// The cache key of a subject's Commons portrait. An internal namespace
/// cannot collide with a user-supplied HTTP URL.
pub fn portrait_key(subject: &Subject) -> String {
    let mut key = format!("commons:v1:{}", subject.title);
    if let Some(group) = &subject.affiliation {
        key.push(':');
        key.push_str(group);
    }
    key
}

fn commons_key(file: &str) -> String {
    format!("commons:file:{file}")
}

fn blob_key(ws: Uuid, url: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("link-previews/{ws}/{}", hex::encode(Sha256::digest(url)))
}

/// A page URL as history remembers it: no fragment, no trailing slash.
fn page_id(url: &str) -> String {
    url.split('#')
        .next()
        .unwrap_or(url)
        .trim_end_matches('/')
        .to_owned()
}

/// Brightness gradients at full frame and two modest center crops, so a
/// re-encoded, resized or lightly cropped copy still matches. A flat tile
/// has too little structure to identify and gets no fingerprint.
pub fn fingerprints(bytes: &[u8]) -> Vec<u64> {
    // Do not inflate oversized or malformed preview headers on a worker.
    if !crate::linkpreview::image_dimensions(bytes)
        .is_some_and(|(w, h)| u64::from(w) * u64::from(h) <= 32_000_000)
    {
        return vec![];
    }
    let Ok(frame) = image::load_from_memory(bytes) else {
        return vec![];
    };
    let small = frame.thumbnail_exact(90, 80).into_luma8();
    [0, 4, 8]
        .into_iter()
        .filter_map(|margin| {
            let crop =
                image::imageops::crop_imm(&small, margin, margin, 90 - 2 * margin, 80 - 2 * margin);
            let grid = image::imageops::thumbnail(&*crop, 9, 8);
            let mut hash = 0u64;
            for row in grid.rows() {
                let mut left = None;
                for pixel in row {
                    if let Some(previous) = left {
                        hash = (hash << 1) | u64::from(previous > pixel[0]);
                    }
                    left = Some(pixel[0]);
                }
            }
            (10..=54).contains(&hash.count_ones()).then_some(hash)
        })
        .collect()
}

fn dimensions(row: &LinkPreview) -> Option<(u32, u32)> {
    let w = u32::try_from(row.image_width?).ok()?;
    let h = u32::try_from(row.image_height?).ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

fn hashes_of(row: &LinkPreview) -> Vec<u64> {
    row.image_hashes.iter().map(|h| *h as u64).collect()
}

fn credit_label(credit: &Credit) -> String {
    format!("{} · Wikimedia Commons · {}", credit.author, credit.license)
}

/// "Alex_Rivera_at_the_2024_gala_(cropped).jpg" → "Alex Rivera at the 2024 gala".
fn commons_caption(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let spaced = stem.replace('_', " ");
    spaced
        .split(" (")
        .next()
        .unwrap_or(&spaced)
        .trim()
        .to_owned()
}

/// Keep the uploader's evidence alongside the credit. A file name often
/// omits the event or clothing that qualified it during tool discovery.
/// Flattening keeps older portrait readers compatible with this cache.
#[derive(Serialize, Deserialize)]
struct CommonsMetadata {
    #[serde(flatten)]
    credit: Credit,
    #[serde(default)]
    description: String,
    #[serde(default)]
    categories: String,
}

// A category can establish clothing, never a person's identity or event.
// Only the file name and uploader's description count for those checks.
fn score_commons(
    plan: &Plan,
    item: &TopicImageCandidate,
    description: &str,
    categories: &str,
) -> Option<(usize, bool, u64)> {
    plan.score(
        item,
        Some(description),
        &format!("{description} {categories}"),
    )
}

fn series_name(file: &str) -> String {
    let caption = commons_caption(file);
    match caption.rsplit_once(' ') {
        Some((name, n)) if n.len() <= 3 && n.bytes().all(|c| c.is_ascii_digit()) => name.to_owned(),
        _ => caption,
    }
}

// Near-identical compositions are still legitimate photos. Defer them to
// fill empty slots only when no more distinct angles are available.
fn similar_composition(a: &Seen, b: &Seen) -> bool {
    a.hashes
        .iter()
        .any(|x| b.hashes.iter().any(|y| (x ^ y).count_ones() <= 10))
}

/// A scored candidate before history is applied.
struct Pick {
    score: (usize, bool, u64),
    order: usize,
    photo: Photo,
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

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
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
        if let Some(r) = row
            && (!r.blob_key.is_empty() || Utc::now() - r.fetched_at < LINK_PREVIEW_RETRY)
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
    pub async fn store_preview(
        &self,
        ws: Uuid,
        url: &str,
        p: Preview,
    ) -> Result<LinkPreview, Error> {
        let mut key = String::new();
        let mut hashes: Vec<i64> = vec![];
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
            let bytes = img.clone();
            hashes = tokio::task::spawn_blocking(move || fingerprints(&bytes))
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|h| h as i64)
                .collect();
        }
        let (width, height) = p.dimensions.map_or((None, None), |(w, h)| {
            (i32::try_from(w).ok(), i32::try_from(h).ok())
        });
        Ok(sqlx::query_as::<_, LinkPreview>(
            "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, video_id, blob_key, image_type, final_url, image_source, image_width, image_height, image_hashes) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14) \
             ON CONFLICT (workspace_id, url) DO UPDATE SET kind = EXCLUDED.kind, title = COALESCE(NULLIF(EXCLUDED.title,''),link_previews.title), \
               description = COALESCE(NULLIF(EXCLUDED.description,''),link_previews.description), site = COALESCE(NULLIF(EXCLUDED.site,''),link_previews.site), video_id = COALESCE(NULLIF(EXCLUDED.video_id,''),link_previews.video_id), \
               blob_key = COALESCE(NULLIF(EXCLUDED.blob_key,''),link_previews.blob_key), image_type = COALESCE(NULLIF(EXCLUDED.image_type,''),link_previews.image_type), \
               final_url = COALESCE(NULLIF(EXCLUDED.final_url,''),link_previews.final_url), image_source = COALESCE(NULLIF(EXCLUDED.image_source,''),link_previews.image_source), \
               image_width = COALESCE(EXCLUDED.image_width,link_previews.image_width), image_height = COALESCE(EXCLUDED.image_height,link_previews.image_height), \
               image_hashes = CASE WHEN cardinality(EXCLUDED.image_hashes) > 0 THEN EXCLUDED.image_hashes ELSE link_previews.image_hashes END, fetched_at = now() \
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
        .bind(&hashes)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Records `row`'s preview under another URL it answers for, sharing
    /// the stored image. An existing row for that URL is left alone.
    async fn alias_preview(&self, ws: Uuid, url: &str, row: &LinkPreview) -> Result<(), Error> {
        sqlx::query(
            "INSERT INTO link_previews (workspace_id, url, kind, title, description, site, video_id, blob_key, image_type, final_url, image_source, image_width, image_height, image_hashes) \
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
        .bind(&row.image_hashes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The subject's identity-checked Commons portrait, looked up once per
    /// workspace. `None` when Commons has no eligible photo (remembered for
    /// a few minutes) or the lookup ran out of time.
    pub async fn subject_portrait(
        &self,
        ws: Uuid,
        subject: &Subject,
    ) -> Result<Option<LinkPreview>, Error> {
        let key = portrait_key(subject);
        let cached = sqlx::query_as::<_, LinkPreview>(
            "SELECT * FROM link_previews WHERE workspace_id=$1 AND url=$2
             AND (blob_key<>'' OR fetched_at > $3)",
        )
        .bind(ws)
        .bind(&key)
        .bind(Utc::now() - COMMONS_RETRY)
        .fetch_optional(&self.pool)
        .await?;
        let row = if let Some(row) = cached {
            row
        } else {
            let Ok(_permit) = SLOTS.acquire().await else {
                return Ok(None);
            };
            let discovery = self.fetcher.subject_photo(subject);
            let Ok(result) = tokio::time::timeout(Duration::from_secs(6), discovery).await else {
                return Ok(None);
            };
            let mut p = Preview {
                kind: KIND_IMAGE,
                ..Default::default()
            };
            if let Some((credit, bytes)) = result {
                p.title = subject.title.clone();
                p.site = "Wikimedia Commons".into();
                p.final_url = credit.source.clone();
                p.dimensions = credit.dimensions;
                p.description = serde_json::to_string(&credit).unwrap_or_default();
                p.image = Some(bytes);
                p.image_type = "image/jpeg".into();
            }
            self.store_preview(ws, &key, p).await?
        };
        let row = self.with_metadata(row).await?;
        self.alias_commons_page(ws, &row).await?;
        Ok(Some(row).filter(|r| !r.blob_key.is_empty()))
    }

    /// Commons files matching `search` that the plan accepts, downloaded
    /// (or served from the cache) in parallel. A search that got no answer
    /// in time is an outage, not an empty match.
    async fn commons_candidates(
        &self,
        ws: Uuid,
        search: &str,
        plan: &Plan,
        deadline: tokio::time::Instant,
    ) -> Result<Vec<(CommonsPhoto, LinkPreview)>, SearchUnavailable> {
        let found = {
            let Ok(Ok(_permit)) = tokio::time::timeout_at(deadline, SLOTS.acquire()).await else {
                return Err(SearchUnavailable(
                    "no fetch slot before the deadline".into(),
                ));
            };
            tokio::time::timeout_at(
                deadline,
                self.fetcher.commons_search(search, MAX_SEARCH_RESULTS),
            )
            .await
            .map_err(|_| SearchUnavailable("no answer before the deadline".into()))??
        };
        let mut series = std::collections::HashSet::new();
        let keep: Vec<CommonsPhoto> = found
            .into_iter()
            .filter(|p| {
                let probe = TopicImageCandidate {
                    source_url: p.credit.source.clone(),
                    image_path: String::new(),
                    title: commons_caption(&p.file),
                    site: "Wikimedia Commons".into(),
                    width: Some(p.width),
                    height: Some(p.height),
                };
                score_commons(plan, &probe, &p.description, &p.categories).is_some()
                    // An outfit gallery needs one shot from a numbered sequence.
                    && (!plan.seeks_outfits() || series.insert(series_name(&p.file)))
            })
            .take(plan.limit + COMMONS_SPARE)
            .collect();
        Ok(join_all(keep.into_iter().map(|photo| async move {
            let row = tokio::time::timeout_at(deadline, self.commons_preview(ws, &photo))
                .await
                .ok()?
                .ok()?;
            (!row.blob_key.is_empty()).then_some((photo, row))
        }))
        .await
        .into_iter()
        .flatten()
        .collect())
    }

    // A composition uses the public file page as the cache key. Make
    // previously cached files work too, without re-fetching their HTML.
    async fn alias_commons_page(&self, ws: Uuid, row: &LinkPreview) -> Result<(), Error> {
        if !row.blob_key.is_empty() && crate::linkpreview::public_image_url(&row.final_url) {
            self.alias_preview(ws, &row.final_url, row).await?;
        }
        Ok(())
    }

    async fn commons_preview(&self, ws: Uuid, photo: &CommonsPhoto) -> Result<LinkPreview, Error> {
        let key = commons_key(&photo.file);
        let cached = sqlx::query_as::<_, LinkPreview>(
            "SELECT * FROM link_previews WHERE workspace_id=$1 AND url=$2
             AND (blob_key<>'' OR fetched_at > $3)",
        )
        .bind(ws)
        .bind(&key)
        .bind(Utc::now() - COMMONS_RETRY)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = cached {
            self.alias_commons_page(ws, &row).await?;
            return Ok(row);
        }
        let thumbnail = {
            let _permit = SLOTS.acquire().await;
            self.fetcher.commons_thumbnail(&photo.thumb_url).await
        };
        let mut p = Preview {
            kind: KIND_IMAGE,
            ..Default::default()
        };
        if let Some((bytes, dims)) = thumbnail {
            let mut credit = photo.credit.clone();
            credit.dimensions = Some(dims);
            p.title = commons_caption(&photo.file);
            p.site = "Wikimedia Commons".into();
            p.final_url = photo.credit.source.clone();
            p.image_url = photo.thumb_url.clone();
            p.dimensions = Some(dims);
            p.description = serde_json::to_string(&CommonsMetadata {
                credit,
                description: photo.description.clone(),
                categories: photo.categories.clone(),
            })
            .unwrap_or_default();
            p.image = Some(bytes);
            p.image_type = "image/jpeg".into();
        }
        let row = self.store_preview(ws, &key, p).await?;
        if !row.blob_key.is_empty() {
            self.alias_preview(ws, &photo.thumb_url, &row).await?;
            self.alias_commons_page(ws, &row).await?;
        }
        Ok(row)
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
        // not turn the credit or the entire link-preview list into a 500.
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
            row.image_hashes = tokio::task::spawn_blocking(move || fingerprints(&bytes))
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|v| v as i64)
                .collect();
            sqlx::query("UPDATE link_previews SET image_width=$2,image_height=$3,image_hashes=$4 WHERE id=$1")
                .bind(row.id).bind(row.image_width).bind(row.image_height).bind(&row.image_hashes)
                .execute(&self.pool).await?;
        }
        Ok(row)
    }

    fn seen(row: &LinkPreview, page_url: &str) -> Seen {
        Seen {
            source: page_id(page_url),
            // Only the client has a local image id. Pixel area is not unique.
            pixels: 0,
            hashes: hashes_of(row),
        }
    }

    async fn candidate_preview(
        &self,
        ws: Uuid,
        candidate: &Candidate,
    ) -> Result<LinkPreview, Error> {
        if let Some(id) = candidate.preview_id
            && let Some(row) = sqlx::query_as::<_, LinkPreview>(
                "SELECT * FROM link_previews WHERE workspace_id=$1 AND id=$2 AND blob_key<>'' AND final_url=$3"
            ).bind(ws).bind(id).bind(&candidate.url).fetch_optional(&self.pool).await? {
                return Ok(row);
            }
        self.preview(ws, &candidate.url).await
    }

    /// Runs the pass: everything the plan allows is fetched at once within
    /// the budget, scored, and reduced to what the conversation hasn't shown.
    pub async fn resolve(&self, req: Request) -> Result<Resolved, Error> {
        if req.plan.limit == 0 {
            return Ok(Resolved::new(vec![]));
        }
        let ws = req.workspace_id;
        let deadline = tokio::time::Instant::now() + req.budget;
        let candidates: Vec<&Candidate> = req.candidates.iter().take(MAX_CANDIDATE_URLS).collect();
        let pages = join_all(candidates.iter().map(|c| async {
            tokio::time::timeout_at(deadline, self.candidate_preview(ws, c))
                .await
                .ok()
                .and_then(Result::ok)
        }));
        let portrait = async {
            match &req.subject {
                Some(subject) if req.plan.is_profile() => {
                    tokio::time::timeout_at(deadline, self.subject_portrait(ws, subject))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                }
                _ => None,
            }
        };
        let commons = async {
            match &req.search {
                Some(query) if !req.plan.is_profile() => {
                    self.commons_candidates(ws, query, &req.plan, deadline)
                        .await
                }
                _ => Ok(vec![]),
            }
        };
        let (pages, portrait, commons) = tokio::join!(pages, portrait, commons);
        // The other sources still count; the caller just learns the set
        // may be incomplete instead of reading it as "nothing matched".
        let (commons, unavailable) = match commons {
            Ok(commons) => (commons, false),
            Err(err) => {
                tracing::warn!(%err, "photos: Commons search");
                (vec![], true)
            }
        };

        let mut picks: Vec<Pick> = vec![];
        for (order, (candidate, row)) in candidates.iter().zip(pages).enumerate() {
            let Some(row) = row else { continue };
            let Some((w, h)) = dimensions(&row).filter(|_| !row.blob_key.is_empty()) else {
                continue;
            };
            let page_url = if row.final_url.is_empty() {
                row.url.clone()
            } else {
                row.final_url.clone()
            };
            let item = TopicImageCandidate {
                source_url: page_url.clone(),
                image_path: image_route(row.id),
                title: row.title.clone(),
                site: row.site.clone(),
                width: Some(w),
                height: Some(h),
            };
            let caption = candidate
                .caption
                .as_deref()
                .filter(|c| !c.trim().is_empty());
            let metadata = row
                .url
                .starts_with("commons:")
                .then(|| serde_json::from_str::<CommonsMetadata>(&row.description).ok())
                .flatten();
            // Use the same evidence as the original search. Neither an
            // author's name nor a license is evidence of the subject.
            let score = match &metadata {
                Some(meta) => score_commons(&req.plan, &item, &meta.description, &meta.categories),
                None => req.plan.score(&item, caption, &row.description),
            };
            let Some(score) = score else { continue };
            let credit = metadata.map(|meta| meta.credit);
            let seen = Self::seen(&row, &page_url);
            picks.push(Pick {
                score,
                order,
                photo: Photo {
                    preview_id: row.id,
                    image_url: image_route(row.id),
                    page_url,
                    image_source: row.image_source.clone(),
                    caption: caption
                        .map(str::to_owned)
                        .unwrap_or_else(|| row.title.clone()),
                    source: credit
                        .as_ref()
                        .map(credit_label)
                        .unwrap_or_else(|| display_domain(&item.source_url, &row.site)),
                    credit,
                    width: w,
                    height: h,
                    profile: false,
                    seen,
                },
            });
        }
        for (i, (photo, row)) in commons.into_iter().enumerate() {
            let Some((w, h)) = dimensions(&row) else {
                continue;
            };
            let credit: Credit = match serde_json::from_str(&row.description) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let item = TopicImageCandidate {
                source_url: credit.source.clone(),
                image_path: image_route(row.id),
                title: row.title.clone(),
                site: row.site.clone(),
                width: Some(w),
                height: Some(h),
            };
            let Some(score) =
                score_commons(&req.plan, &item, &photo.description, &photo.categories)
            else {
                continue;
            };
            let seen = Self::seen(&row, &credit.source);
            picks.push(Pick {
                score,
                order: MAX_CANDIDATE_URLS + i,
                photo: Photo {
                    preview_id: row.id,
                    image_url: image_route(row.id),
                    page_url: credit.source.clone(),
                    image_source: row.image_source.clone(),
                    caption: row.title.clone(),
                    source: credit_label(&credit),
                    credit: Some(credit),
                    width: w,
                    height: h,
                    profile: false,
                    seen,
                },
            });
        }
        picks.sort_by(|a, b| b.score.cmp(&a.score).then(a.order.cmp(&b.order)));

        let mut shown = req.history;
        let mut chosen: Vec<(usize, Photo)> = vec![];
        if let Some(row) = portrait
            && let Some((w, h)) = dimensions(&row)
            && let Ok(credit) = serde_json::from_str::<Credit>(&row.description)
        {
            let seen = Self::seen(&row, &credit.source);
            if !shown.iter().any(|s| s.matches(&seen)) {
                shown.push(seen.clone());
                chosen.push((
                    0,
                    Photo {
                        preview_id: row.id,
                        image_url: image_route(row.id),
                        page_url: credit.source.clone(),
                        image_source: row.image_source.clone(),
                        caption: row.title.clone(),
                        source: credit_label(&credit),
                        credit: Some(credit),
                        width: w,
                        height: h,
                        profile: true,
                        seen,
                    },
                ));
            }
        }
        let mut spare = Vec::new();
        for pick in picks {
            if chosen.len() >= req.plan.limit {
                break;
            }
            if shown.iter().any(|s| s.matches(&pick.photo.seen)) {
                continue;
            }
            if !req.keep_order
                && chosen
                    .iter()
                    .any(|(_, p)| similar_composition(&p.seen, &pick.photo.seen))
            {
                spare.push(pick);
                continue;
            }
            shown.push(pick.photo.seen.clone());
            chosen.push((pick.order, pick.photo));
        }
        for pick in spare {
            if chosen.len() >= req.plan.limit {
                break;
            }
            if !shown.iter().any(|s| s.matches(&pick.photo.seen)) {
                shown.push(pick.photo.seen.clone());
                chosen.push((pick.order, pick.photo));
            }
        }
        if req.keep_order {
            chosen.sort_by_key(|(order, _)| *order);
        }
        let mut resolved = Resolved::new(chosen.into_iter().map(|(_, photo)| photo).collect());
        resolved.unavailable = unavailable;
        Ok(resolved)
    }
}

#[cfg(test)]
mod tests;
