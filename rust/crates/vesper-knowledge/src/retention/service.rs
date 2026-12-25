//! The Deep Reader annotations, reading progress, offline article and
//! transcript readers, and FSRS-5 flashcards. Queries are plain SQL over the retention tables.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{
    LearningCheck, LearningCourse, LearningLesson, LibraryItem, ReaderAnnotation, ReaderProgress,
    RetentionCard, RetentionReviewLog,
};

use super::fsrs::{
    self, CardState, IntervalPreviews, Rating, STATE_LEARNING, STATE_NEW, STATE_RELEARNING,
    STATE_REVIEW,
};
use crate::linkpreview::{self, Fetcher};

const MAX_ARTICLE_CACHE_ENTRIES: usize = 64;
const ARTICLE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MAX_BATCH_CARDS: usize = 25;
const MAX_DECK_RUNES: usize = 120;
const MAX_QUOTE_RUNES: usize = 8000;
const MAX_NOTE_RUNES: usize = 8000;
const MAX_CARD_TEXT_RUNES: usize = 8000;

const VALID_SOURCE_KINDS: [&str; 4] = ["pdf", "web", "video", "page"];
const VALID_COLORS: [&str; 5] = ["yellow", "green", "blue", "pink", "purple"];

const CARD_COLS: &str = "id, workspace_id, user_id, deck, front, back, hint, tags, \
     source_kind, source_id, source_title, annotation_id, course_id, lesson_key, \
     state, stability, difficulty, elapsed_days, scheduled_days, \
     reps, lapses, due_at, last_review_at, suspended, created_at, updated_at";

const ANNOTATION_COLS: &str = "id, workspace_id, user_id, source_kind, source_id, source_title, \
     source_url, quote, note, color, locator, created_at, updated_at";

/// One timed caption entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptionLine {
    pub start: f64,
    pub dur: f64,
    pub text: String,
}

/// A video's captions in one language.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Transcript {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub length_seconds: i32,
    pub language: String,
    pub auto_generated: bool,
    pub languages: Vec<String>,
    pub lines: Vec<CaptionLine>,
}

/// Port for the YouTube transcript fetcher (video id and language in,
/// captions out). No production adapter over `vesper-comms::transcript` is
/// installed yet. Without one, [`Service::read_transcript`] is off.
pub trait TranscriptSource: Send + Sync {
    fn fetch<'a>(
        &'a self,
        video_id: &'a str,
        lang: &'a str,
    ) -> BoxFuture<'a, Result<Transcript, AppError>>;
}

/// `m:ss`, or `h:mm:ss` from an hour up.
pub fn timestamp(sec: f64) -> String {
    let s = sec as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[derive(Debug, Clone)]
struct CachedArticle {
    title: String,
    site: String,
    markdown: String,
    word_count: i32,
    read_mins: i32,
    expires_at: Instant,
}

/// Manages Deep Reader annotations, reading progress, offline article &
/// transcript fetching, and FSRS-5 active retention flashcards.
pub struct Service {
    pool: PgPool,
    fetcher: Arc<Fetcher>,
    youtube: Option<Arc<dyn TranscriptSource>>,
    article_cache: Mutex<HashMap<String, CachedArticle>>,
}

impl Service {
    pub fn new(
        pool: PgPool,
        fetcher: Arc<Fetcher>,
        youtube: Option<Arc<dyn TranscriptSource>>,
    ) -> Self {
        Self {
            pool,
            fetcher,
            youtube,
            article_cache: Mutex::new(HashMap::new()),
        }
    }
}

fn internal(e: impl std::error::Error + Send + Sync + 'static) -> AppError {
    AppError::internal(e)
}

fn rune_count(s: &str) -> usize {
    s.chars().count()
}

fn truncate_runes(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// --- Deep Reader Annotations ---

/// A highlight or margin note anchored to a PDF, web article, video, or page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub source_kind: String,
    pub source_id: String,
    pub source_title: String,
    pub source_url: String,
    pub quote: String,
    pub note: String,
    pub color: String,
    pub locator: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<ReaderAnnotation> for Annotation {
    fn from(a: ReaderAnnotation) -> Self {
        Self {
            id: a.id,
            workspace_id: a.workspace_id,
            user_id: a.user_id,
            source_kind: a.source_kind,
            source_id: a.source_id,
            source_title: a.source_title,
            source_url: a.source_url,
            quote: a.quote,
            note: a.note,
            color: a.color,
            locator: if a.locator.is_null() {
                json!({})
            } else {
                a.locator
            },
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }
}

/// Narrows `list_annotations` results.
#[derive(Debug, Clone, Default)]
pub struct AnnotationFilter {
    pub source_kind: String,
    pub source_id: String,
    pub query: String,
    pub limit: i64,
}

/// Creates a new reader annotation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateAnnotationInput {
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub color: String,
    /// Absent or `null` means `{}`.
    #[serde(default)]
    pub locator: Option<Value>,
}

/// Patches an existing reader annotation. A present `locator` (even `null`,
/// which means `{}`) replaces the old one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateAnnotationInput {
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub locator: Option<Value>,
}

fn validate_source_kind(kind: &str) -> Result<String, AppError> {
    let k = kind.trim().to_lowercase();
    if !VALID_SOURCE_KINDS.contains(&k.as_str()) {
        return Err(AppError::invalid(
            "source_kind",
            "must be one of pdf, web, video, page",
        ));
    }
    Ok(k)
}

fn validate_color(color: &str) -> Result<String, AppError> {
    let c = color.trim().to_lowercase();
    if c.is_empty() {
        return Ok("yellow".to_string());
    }
    if !VALID_COLORS.contains(&c.as_str()) {
        return Err(AppError::invalid(
            "color",
            "must be one of yellow, green, blue, pink, purple",
        ));
    }
    Ok(c)
}

fn normalize_json_object(raw: Option<&Value>, field: &str) -> Result<Value, AppError> {
    match raw {
        None | Some(Value::Null) => Ok(json!({})),
        Some(v @ Value::Object(_)) => Ok(v.clone()),
        Some(_) => Err(AppError::invalid(field, "must be a JSON object")),
    }
}

impl Service {
    /// The person's highlights and margin notes.
    pub async fn list_annotations(
        &self,
        ws: Uuid,
        user_id: Uuid,
        filter: &AnnotationFilter,
    ) -> Result<Vec<Annotation>, AppError> {
        self.annotation_page(ws, user_id, filter, None, None).await
    }

    pub async fn annotation_page(
        &self,
        ws: Uuid,
        user_id: Uuid,
        filter: &AnnotationFilter,
        before: Option<Uuid>,
        id: Option<Uuid>,
    ) -> Result<Vec<Annotation>, AppError> {
        let limit = if filter.limit <= 0 {
            50
        } else {
            filter.limit.min(200)
        };
        let source_kind = if filter.source_kind.trim().is_empty() {
            String::new()
        } else {
            validate_source_kind(&filter.source_kind)?
        };
        let source_id = filter.source_id.trim();
        let q = filter.query.trim();

        let rows = sqlx::query_as::<_, ReaderAnnotation>(sqlx::AssertSqlSafe(format!(
            "SELECT {ANNOTATION_COLS}
		FROM reader_annotations
		WHERE workspace_id = $1 AND user_id = $2
		  AND ($3 = '' OR source_kind = $3)
		  AND ($4 = '' OR source_id = $4)
		  AND ($5 = '' OR quote ILIKE '%' || $5 || '%' OR note ILIKE '%' || $5 || '%' OR source_title ILIKE '%' || $5 || '%')
		  AND ($7::uuid IS NULL OR (created_at,id) < (SELECT created_at,id FROM reader_annotations WHERE id=$7 AND workspace_id=$1 AND user_id=$2))
          AND ($8::uuid IS NULL OR id=$8)
        ORDER BY created_at DESC, id DESC
        LIMIT $6"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(source_kind)
        .bind(source_id)
        .bind(q)
        .bind(limit)
        .bind(before)
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Annotation::from).collect())
    }

    /// Stores a new highlight or margin note.
    pub async fn create_annotation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: &CreateAnnotationInput,
    ) -> Result<Annotation, AppError> {
        let kind = validate_source_kind(&input.source_kind)?;
        let source_id = input.source_id.trim();
        if source_id.is_empty() || rune_count(source_id) > 512 {
            return Err(AppError::invalid("source_id", "must be 1–512 characters"));
        }
        let quote = input.quote.trim();
        if quote.is_empty() || rune_count(quote) > MAX_QUOTE_RUNES {
            return Err(AppError::invalid(
                "quote",
                format!("must be 1–{MAX_QUOTE_RUNES} characters"),
            ));
        }
        let note = input.note.trim();
        if rune_count(note) > MAX_NOTE_RUNES {
            return Err(AppError::invalid(
                "note",
                format!("must be at most {MAX_NOTE_RUNES} characters"),
            ));
        }
        let color = validate_color(&input.color)?;
        let locator = normalize_json_object(input.locator.as_ref(), "locator")?;
        let title = truncate_runes(input.source_title.trim(), 500);
        let raw_url = truncate_runes(input.source_url.trim(), 2048);

        let row = sqlx::query_as::<_, ReaderAnnotation>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO reader_annotations
		  (workspace_id, user_id, source_kind, source_id, source_title, source_url, quote, note, color, locator)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
		RETURNING {ANNOTATION_COLS}"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(kind)
        .bind(source_id)
        .bind(title)
        .bind(raw_url)
        .bind(quote)
        .bind(note)
        .bind(color)
        .bind(locator)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(row.into())
    }

    /// Modifies note, color, quote, or locator on an owned annotation.
    pub async fn update_annotation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
        input: &UpdateAnnotationInput,
    ) -> Result<Annotation, AppError> {
        let mut cur = self.get_annotation(ws, user_id, id).await?;
        if let Some(q) = &input.quote {
            let q = q.trim();
            if q.is_empty() || rune_count(q) > MAX_QUOTE_RUNES {
                return Err(AppError::invalid(
                    "quote",
                    format!("must be 1–{MAX_QUOTE_RUNES} characters"),
                ));
            }
            cur.quote = q.to_string();
        }
        if let Some(n) = &input.note {
            let n = n.trim();
            if rune_count(n) > MAX_NOTE_RUNES {
                return Err(AppError::invalid(
                    "note",
                    format!("must be at most {MAX_NOTE_RUNES} characters"),
                ));
            }
            cur.note = n.to_string();
        }
        if let Some(c) = &input.color {
            cur.color = validate_color(c)?;
        }
        if input.locator.is_some() {
            cur.locator = normalize_json_object(input.locator.as_ref(), "locator")?;
        }

        let row = sqlx::query_as::<_, ReaderAnnotation>(sqlx::AssertSqlSafe(format!(
            "UPDATE reader_annotations
		SET quote = $4, note = $5, color = $6, locator = $7, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {ANNOTATION_COLS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .bind(&cur.quote)
        .bind(&cur.note)
        .bind(&cur.color)
        .bind(&cur.locator)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        row.map(Annotation::from).ok_or_else(AppError::not_found)
    }

    async fn get_annotation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<Annotation, AppError> {
        let row = sqlx::query_as::<_, ReaderAnnotation>(sqlx::AssertSqlSafe(format!(
            "SELECT {ANNOTATION_COLS}
		FROM reader_annotations
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        row.map(Annotation::from).ok_or_else(AppError::not_found)
    }

    /// Deletes an owned annotation.
    pub async fn delete_annotation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM reader_annotations
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }
}

// --- Reading Progress ---

/// Where the person left off in a PDF, web article, video, or page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub source_kind: String,
    pub source_id: String,
    pub position: Value,
    pub percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<ReaderProgress> for Progress {
    fn from(p: ReaderProgress) -> Self {
        Self {
            source_kind: p.source_kind,
            source_id: p.source_id,
            position: if p.position.is_null() {
                json!({})
            } else {
                p.position
            },
            percent: p.percent,
            updated_at: Some(p.updated_at),
        }
    }
}

/// Updates reading position and completion percentage.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertProgressInput {
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub position: Option<Value>,
    #[serde(default)]
    pub percent: f64,
}

const PROGRESS_COLS: &str =
    "workspace_id, user_id, source_kind, source_id, position, percent, updated_at";

impl Service {
    /// The saved reading position (or a zero [`Progress`] if none yet).
    pub async fn get_progress(
        &self,
        ws: Uuid,
        user_id: Uuid,
        source_kind: &str,
        source_id: &str,
    ) -> Result<Progress, AppError> {
        let kind = validate_source_kind(source_kind)?;
        let sid = source_id.trim();
        if sid.is_empty() {
            return Err(AppError::invalid("source_id", "is required"));
        }
        let row = sqlx::query_as::<_, ReaderProgress>(sqlx::AssertSqlSafe(format!(
            "SELECT {PROGRESS_COLS}
		FROM reader_progress
		WHERE workspace_id = $1 AND user_id = $2 AND source_kind = $3 AND source_id = $4"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(&kind)
        .bind(sid)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(match row {
            Some(r) => r.into(),
            None => Progress {
                source_kind: kind,
                source_id: sid.to_string(),
                position: json!({}),
                percent: 0.0,
                updated_at: None,
            },
        })
    }

    /// Saves the person's reading position.
    pub async fn upsert_progress(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: &UpsertProgressInput,
    ) -> Result<Progress, AppError> {
        let kind = validate_source_kind(&input.source_kind)?;
        let sid = input.source_id.trim();
        if sid.is_empty() || rune_count(sid) > 512 {
            return Err(AppError::invalid("source_id", "must be 1–512 characters"));
        }
        let pos = normalize_json_object(input.position.as_ref(), "position")?;
        let pct = fsrs::clamp(input.percent, 0.0, 100.0);

        let row = sqlx::query_as::<_, ReaderProgress>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO reader_progress (workspace_id, user_id, source_kind, source_id, position, percent, updated_at)
		VALUES ($1, $2, $3, $4, $5, $6, now())
		ON CONFLICT (workspace_id, user_id, source_kind, source_id)
		DO UPDATE SET position = EXCLUDED.position, percent = EXCLUDED.percent, updated_at = now()
		RETURNING {PROGRESS_COLS}"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(kind)
        .bind(sid)
        .bind(pos)
        .bind(pct)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(row.into())
    }
}

// --- Offline Web Article Reader ---

/// A cleaned readable Markdown rendition of a public web article.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ArticleView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub site: String,
    pub markdown: String,
    pub word_count: i32,
    pub reading_minutes: i32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline_fallback: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
}

const LIBRARY_ITEM_COLS: &str = "id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp";

impl Service {
    async fn get_library_item(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<LibraryItem, AppError> {
        sqlx::query_as::<_, LibraryItem>(sqlx::AssertSqlSafe(format!(
            "SELECT {LIBRARY_ITEM_COLS} FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(AppError::not_found)
    }

    /// Fetches a public web page (or resolves it from a Library link item) and
    /// formats readable Markdown paragraphs with word count & reading time.
    pub async fn read_article(
        &self,
        ws: Uuid,
        user_id: Uuid,
        item_id: Option<Uuid>,
        raw_url: &str,
    ) -> Result<ArticleView, AppError> {
        let (mut fallback_title, mut fallback_site, mut fallback_summary) =
            (String::new(), String::new(), String::new());
        let mut target_url = raw_url.trim().to_string();

        if let Some(id) = item_id {
            let item = self.get_library_item(ws, user_id, id).await?;
            if target_url.is_empty() {
                target_url = item.url.trim().to_string();
            }
            fallback_title = item.title;
            fallback_site = item.site;
            fallback_summary = item.summary.trim().to_string();
        }

        if target_url.is_empty() {
            return Err(AppError::invalid(
                "url",
                "provide url or a library link item_id",
            ));
        }
        if !linkpreview::valid(&target_url) {
            return Err(AppError::invalid("url", "must be a valid http(s) URL"));
        }

        if fallback_site.is_empty()
            && let Ok(u) = url::Url::parse(&target_url)
            && let Some(h) = u.host_str()
        {
            fallback_site = h.strip_prefix("www.").unwrap_or(h).to_string();
        }

        if let Some(cached) = self.get_cached_article(&target_url) {
            let title = if cached.title.is_empty() {
                fallback_title
            } else {
                cached.title
            };
            return Ok(ArticleView {
                item_id,
                url: target_url,
                title,
                site: first_non_empty(&[&cached.site, &fallback_site]),
                markdown: cached.markdown,
                word_count: cached.word_count,
                reading_minutes: cached.read_mins,
                offline_fallback: false,
                cached: true,
            });
        }

        let (title, text) = match self.fetcher.page_text(&target_url).await {
            Ok(v) => v,
            Err(err) => {
                if !fallback_summary.is_empty() {
                    let md = format_readable_markdown(&fallback_summary);
                    let (wc, mins) = reading_stats(&md);
                    return Ok(ArticleView {
                        item_id,
                        title: first_non_empty(&[&fallback_title, &fallback_site, &target_url]),
                        url: target_url,
                        site: fallback_site,
                        markdown: md,
                        word_count: wc,
                        reading_minutes: mins,
                        offline_fallback: true,
                        cached: false,
                    });
                }
                return Err(AppError::conflict(format!(
                    "couldn't fetch article text: {err}"
                )));
            }
        };

        let md = format_readable_markdown(&text);
        let (wc, mins) = reading_stats(&md);
        let resolved_title =
            first_non_empty(&[&title, &fallback_title, &fallback_site, &target_url]);
        self.put_cached_article(
            &target_url,
            CachedArticle {
                title: resolved_title.clone(),
                site: fallback_site.clone(),
                markdown: md.clone(),
                word_count: wc,
                read_mins: mins,
                expires_at: Instant::now() + ARTICLE_CACHE_TTL,
            },
        );
        Ok(ArticleView {
            item_id,
            url: target_url,
            title: resolved_title,
            site: fallback_site,
            markdown: md,
            word_count: wc,
            reading_minutes: mins,
            offline_fallback: false,
            cached: false,
        })
    }

    fn get_cached_article(&self, raw_url: &str) -> Option<CachedArticle> {
        let mut cache = self.article_cache.lock().ok()?;
        match cache.get(raw_url) {
            Some(c) if Instant::now() <= c.expires_at => Some(c.clone()),
            Some(_) => {
                cache.remove(raw_url);
                None
            }
            None => None,
        }
    }

    fn put_cached_article(&self, raw_url: &str, entry: CachedArticle) {
        let Ok(mut cache) = self.article_cache.lock() else {
            return;
        };
        if cache.len() >= MAX_ARTICLE_CACHE_ENTRIES {
            let now = Instant::now();
            cache.retain(|_, v| now <= v.expires_at);
            if cache.len() >= MAX_ARTICLE_CACHE_ENTRIES
                && let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.expires_at)
                    .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(raw_url.to_string(), entry);
    }
}

fn format_readable_markdown(text: &str) -> String {
    text.replace("\r\n", "\n")
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn reading_stats(md: &str) -> (i32, i32) {
    let words = md.split_whitespace().count();
    if words == 0 {
        return (0, 0);
    }
    let minutes = ((words as f64) / 220.0).ceil().max(1.0) as i32;
    (words as i32, minutes)
}

fn first_non_empty(vals: &[&str]) -> String {
    vals.iter()
        .map(|v| v.trim())
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .to_string()
}

// --- Video Transcript Reader ---

/// One timed caption entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub start: f64,
    pub dur: f64,
    pub text: String,
    pub timestamp: String,
}

/// Timed captions for a YouTube video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Uuid>,
    pub video_id: String,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    pub length_seconds: i32,
    pub language: String,
    pub auto_generated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    pub lines: Vec<TranscriptLine>,
}

impl Service {
    /// Loads timed YouTube captions for a video URL or Library item.
    pub async fn read_transcript(
        &self,
        ws: Uuid,
        user_id: Uuid,
        item_id: Option<Uuid>,
        raw_url: &str,
        lang: &str,
    ) -> Result<TranscriptView, AppError> {
        let mut target_url = raw_url.trim().to_string();
        let mut fallback_title = String::new();

        if let Some(id) = item_id {
            let item = self.get_library_item(ws, user_id, id).await?;
            fallback_title = item.title.clone();
            if target_url.is_empty() {
                if !item.url.trim().is_empty() {
                    target_url = item.url.trim().to_string();
                } else if !item.video_id.trim().is_empty() {
                    target_url =
                        format!("https://www.youtube.com/watch?v={}", item.video_id.trim());
                }
            }
        }

        if target_url.is_empty() {
            return Err(AppError::invalid(
                "url",
                "provide a YouTube url or library item_id",
            ));
        }
        let vid = vesper_core::youtube::video_id(&target_url)?;
        let Some(youtube) = &self.youtube else {
            return Err(AppError::conflict("video transcripts aren't available"));
        };
        let tr = youtube.fetch(&vid, lang).await?;
        let lines = tr
            .lines
            .iter()
            .map(|l| TranscriptLine {
                start: l.start,
                dur: l.dur,
                text: l.text.clone(),
                timestamp: timestamp(l.start),
            })
            .collect();
        Ok(TranscriptView {
            item_id,
            url: format!("https://www.youtube.com/watch?v={}", tr.video_id),
            title: first_non_empty(&[&tr.title, &fallback_title]),
            video_id: tr.video_id,
            channel: tr.channel,
            length_seconds: tr.length_seconds,
            language: tr.language,
            auto_generated: tr.auto_generated,
            languages: tr.languages,
            lines,
        })
    }
}

// --- Retention Cards & FSRS-5 Queue ---

/// An FSRS-5 spaced-repetition flashcard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub deck: String,
    pub front: String,
    pub back: String,
    pub hint: String,
    pub tags: Vec<String>,
    pub source_kind: String,
    pub source_id: String,
    pub source_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub course_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lesson_key: String,
    pub state: String,
    pub stability: f64,
    pub difficulty: f64,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub reps: i32,
    pub lapses: i32,
    pub due_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_review_at: Option<DateTime<Utc>>,
    pub suspended: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<RetentionCard> for Card {
    fn from(c: RetentionCard) -> Self {
        Self {
            id: c.id,
            workspace_id: c.workspace_id,
            user_id: c.user_id,
            deck: c.deck,
            front: c.front,
            back: c.back,
            hint: c.hint,
            tags: c.tags,
            source_kind: c.source_kind,
            source_id: c.source_id,
            source_title: c.source_title,
            annotation_id: c.annotation_id,
            course_id: c.course_id,
            lesson_key: c.lesson_key,
            state: c.state,
            stability: c.stability,
            difficulty: c.difficulty,
            elapsed_days: c.elapsed_days,
            scheduled_days: c.scheduled_days,
            reps: c.reps,
            lapses: c.lapses,
            due_at: c.due_at,
            last_review_at: c.last_review_at,
            suspended: c.suspended,
            created_at: c.created_at,
            updated_at: c.updated_at,
        }
    }
}

impl Card {
    fn fsrs_state(&self) -> CardState {
        CardState {
            state: self.state.clone(),
            stability: self.stability,
            difficulty: self.difficulty,
            elapsed_days: self.elapsed_days,
            scheduled_days: self.scheduled_days,
            reps: self.reps,
            lapses: self.lapses,
            due_at: self.due_at,
            last_review_at: self.last_review_at,
        }
    }
}

/// Narrows `list_cards` results.
#[derive(Debug, Clone, Default)]
pub struct CardFilter {
    pub deck: String,
    pub state: String,
    pub due_only: bool,
    pub include_suspended: bool,
    pub query: String,
    pub limit: i64,
}

/// Creates a new flashcard.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateCardInput {
    #[serde(default)]
    pub deck: String,
    #[serde(default)]
    pub front: String,
    #[serde(default)]
    pub back: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub annotation_id: Option<Uuid>,
    #[serde(default)]
    pub course_id: Option<Uuid>,
    #[serde(default)]
    pub lesson_key: String,
}

/// Patches an existing flashcard.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateCardInput {
    #[serde(default)]
    pub deck: Option<String>,
    #[serde(default)]
    pub front: Option<String>,
    #[serde(default)]
    pub back: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub suspended: Option<bool>,
}

/// A due card enriched with live retrievability and FSRS-5 interval previews.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    pub card: Card,
    pub retrievability: f64,
    pub previews: IntervalPreviews,
}

/// Card counts in one deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckSummary {
    pub name: String,
    pub total: i32,
    pub due: i32,
    pub new_count: i32,
    pub review_count: i32,
}

/// The person's spaced-repetition state.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RetentionStats {
    pub total_cards: i32,
    pub due_now: i32,
    pub new_count: i32,
    pub learning_count: i32,
    pub review_count: i32,
    pub reviewed_today: i32,
    pub streak_days: i32,
    pub avg_retrievability: f64,
    pub decks: Vec<DeckSummary>,
}

/// Returned by `GET /api/v1/retention/queue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueResponse {
    pub due: Vec<QueueItem>,
    pub stats: RetentionStats,
}

/// A single FSRS-5 review event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewLog {
    pub id: Uuid,
    pub card_id: Uuid,
    pub rating: i16,
    pub state_before: String,
    pub state_after: String,
    pub stability_before: f64,
    pub stability_after: f64,
    pub difficulty_before: f64,
    pub difficulty_after: f64,
    pub elapsed_days: f64,
    pub scheduled_days: f64,
    pub duration_ms: i32,
    pub reviewed_at: DateTime<Utc>,
}

impl From<RetentionReviewLog> for ReviewLog {
    fn from(l: RetentionReviewLog) -> Self {
        Self {
            id: l.id,
            card_id: l.card_id,
            rating: l.rating,
            state_before: l.state_before,
            state_after: l.state_after,
            stability_before: l.stability_before,
            stability_after: l.stability_after,
            difficulty_before: l.difficulty_before,
            difficulty_after: l.difficulty_after,
            elapsed_days: l.elapsed_days,
            scheduled_days: l.scheduled_days,
            duration_ms: l.duration_ms,
            reviewed_at: l.reviewed_at,
        }
    }
}

/// Returned after reviewing a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewResult {
    pub card: Card,
    pub log: ReviewLog,
    pub next_interval: String,
    pub previews: IntervalPreviews,
}

/// Returned by `seed_cards_from_course`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SeedCourseResult {
    pub created: i32,
    pub skipped: i32,
    pub deck: String,
    pub cards: Vec<Card>,
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for t in tags {
        let mut t = t.trim().to_string();
        if t.is_empty() || seen.contains(&t) {
            continue;
        }
        if rune_count(&t) > 64 {
            t = truncate_runes(&t, 64);
        }
        seen.insert(t.clone());
        out.push(t);
        if out.len() >= 20 {
            break;
        }
    }
    out
}

fn normalize_card_input(mut input: CreateCardInput) -> Result<CreateCardInput, AppError> {
    input.deck = input.deck.trim().to_string();
    if input.deck.is_empty() {
        input.deck = "General".to_string();
    }
    if rune_count(&input.deck) > MAX_DECK_RUNES {
        input.deck = truncate_runes(&input.deck, MAX_DECK_RUNES);
    }
    input.front = input.front.trim().to_string();
    if input.front.is_empty() || rune_count(&input.front) > MAX_CARD_TEXT_RUNES {
        return Err(AppError::invalid(
            "front",
            format!("must be 1–{MAX_CARD_TEXT_RUNES} characters"),
        ));
    }
    input.back = input.back.trim().to_string();
    if input.back.is_empty() || rune_count(&input.back) > MAX_CARD_TEXT_RUNES {
        return Err(AppError::invalid(
            "back",
            format!("must be 1–{MAX_CARD_TEXT_RUNES} characters"),
        ));
    }
    input.hint = input.hint.trim().to_string();
    if rune_count(&input.hint) > 2000 {
        return Err(AppError::invalid("hint", "must be at most 2000 characters"));
    }
    input.tags = normalize_tags(&input.tags);
    input.source_kind = input.source_kind.trim().to_string();
    input.source_id = input.source_id.trim().to_string();
    input.source_title = input.source_title.trim().to_string();
    input.lesson_key = input.lesson_key.trim().to_string();
    Ok(input)
}

async fn insert_card<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    ws: Uuid,
    user_id: Uuid,
    input: &CreateCardInput,
) -> Result<Card, AppError> {
    let row = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO retention_cards
		  (workspace_id, user_id, deck, front, back, hint, tags,
		   source_kind, source_id, source_title, annotation_id, course_id, lesson_key)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
		RETURNING {CARD_COLS}"
    )))
    .bind(ws)
    .bind(user_id)
    .bind(&input.deck)
    .bind(&input.front)
    .bind(&input.back)
    .bind(&input.hint)
    .bind(&input.tags)
    .bind(&input.source_kind)
    .bind(&input.source_id)
    .bind(&input.source_title)
    .bind(input.annotation_id)
    .bind(input.course_id)
    .bind(&input.lesson_key)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    Ok(row.into())
}

impl Service {
    /// Flashcards matching the filter.
    pub async fn list_cards(
        &self,
        ws: Uuid,
        user_id: Uuid,
        filter: &CardFilter,
    ) -> Result<Vec<Card>, AppError> {
        let limit = if filter.limit <= 0 {
            100
        } else {
            filter.limit.min(500)
        };
        let deck = filter.deck.trim();
        let state = filter.state.trim();
        if !state.is_empty()
            && state != STATE_NEW
            && state != STATE_LEARNING
            && state != STATE_REVIEW
            && state != STATE_RELEARNING
        {
            return Err(AppError::invalid(
                "state",
                "must be new, learning, review, or relearning",
            ));
        }
        let q = filter.query.trim();

        let rows = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "SELECT {CARD_COLS}
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2
		  AND ($3 = '' OR deck = $3)
		  AND ($4 = '' OR state = $4)
		  AND ($5 = true OR suspended = false)
		  AND ($6 = false OR (suspended = false AND due_at <= now()))
		  AND ($7 = '' OR front ILIKE '%' || $7 || '%' OR back ILIKE '%' || $7 || '%' OR deck ILIKE '%' || $7 || '%'
              OR source_title ILIKE '%' || $7 || '%' OR source_kind ILIKE '%' || $7 || '%'
              OR source_id ILIKE '%' || $7 || '%' OR array_to_string(tags, ' ') ILIKE '%' || $7 || '%')
		ORDER BY due_at ASC, created_at DESC
		LIMIT $8"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(deck)
        .bind(state)
        .bind(filter.include_suspended)
        .bind(filter.due_only)
        .bind(q)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(Card::from).collect())
    }

    /// Creates a single flashcard.
    pub async fn create_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: CreateCardInput,
    ) -> Result<Card, AppError> {
        let input = normalize_card_input(input)?;
        insert_card(&self.pool, ws, user_id, &input).await
    }

    /// Atomically creates 1..25 flashcards.
    pub async fn create_cards_batch(
        &self,
        ws: Uuid,
        user_id: Uuid,
        inputs: Vec<CreateCardInput>,
    ) -> Result<Vec<Card>, AppError> {
        if inputs.is_empty() || inputs.len() > MAX_BATCH_CARDS {
            return Err(AppError::invalid(
                "cards",
                format!("provide between 1 and {MAX_BATCH_CARDS} cards"),
            ));
        }
        let normalized = inputs
            .into_iter()
            .map(normalize_card_input)
            .collect::<Result<Vec<_>, _>>()?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let mut out = Vec::with_capacity(normalized.len());
        for input in &normalized {
            out.push(insert_card(&mut *tx, ws, user_id, input).await?);
        }
        tx.commit().await.map_err(internal)?;
        Ok(out)
    }

    /// Modifies editable fields on an owned flashcard.
    pub async fn update_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
        input: &UpdateCardInput,
    ) -> Result<Card, AppError> {
        let cur = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "SELECT {CARD_COLS}
		FROM retention_cards
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(AppError::not_found)?;
        let mut cur = Card::from(cur);

        if let Some(d) = &input.deck {
            let mut d = d.trim().to_string();
            if d.is_empty() {
                d = "General".to_string();
            }
            cur.deck = truncate_runes(&d, MAX_DECK_RUNES);
        }
        if let Some(f) = &input.front {
            let f = f.trim();
            if f.is_empty() || rune_count(f) > MAX_CARD_TEXT_RUNES {
                return Err(AppError::invalid(
                    "front",
                    format!("must be 1–{MAX_CARD_TEXT_RUNES} characters"),
                ));
            }
            cur.front = f.to_string();
        }
        if let Some(b) = &input.back {
            let b = b.trim();
            if b.is_empty() || rune_count(b) > MAX_CARD_TEXT_RUNES {
                return Err(AppError::invalid(
                    "back",
                    format!("must be 1–{MAX_CARD_TEXT_RUNES} characters"),
                ));
            }
            cur.back = b.to_string();
        }
        if let Some(h) = &input.hint {
            let h = h.trim();
            if rune_count(h) > 2000 {
                return Err(AppError::invalid("hint", "must be at most 2000 characters"));
            }
            cur.hint = h.to_string();
        }
        if let Some(t) = &input.tags {
            cur.tags = normalize_tags(t);
        }
        if let Some(s) = input.suspended {
            cur.suspended = s;
        }

        let row = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "UPDATE retention_cards
		SET deck = $4, front = $5, back = $6, hint = $7, tags = $8, suspended = $9, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {CARD_COLS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .bind(&cur.deck)
        .bind(&cur.front)
        .bind(&cur.back)
        .bind(&cur.hint)
        .bind(&cur.tags)
        .bind(cur.suspended)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(row.into())
    }

    /// Removes an owned flashcard and its review logs.
    pub async fn delete_card(&self, ws: Uuid, user_id: Uuid, id: Uuid) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM retention_cards
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// The FSRS-5 due queue (with live retrievability & interval previews)
    /// along with deck breakdown, review-today count, and streak statistics.
    pub async fn get_queue(
        &self,
        ws: Uuid,
        user_id: Uuid,
        deck: &str,
        limit: usize,
    ) -> Result<QueueResponse, AppError> {
        let limit = if limit == 0 { 30 } else { limit.min(200) };
        let deck = deck.trim();
        let now = Utc::now();

        let rows = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "SELECT {CARD_COLS}
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2 AND suspended = false
		ORDER BY due_at ASC, created_at ASC"
        )))
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let mut stats = RetentionStats::default();
        let mut deck_map: HashMap<String, DeckSummary> = HashMap::new();
        let mut due_items: Vec<QueueItem> = Vec::new();
        let (mut r_sum, mut r_count) = (0.0f64, 0u32);

        for row in rows {
            let c = Card::from(row);
            let is_due = c.due_at <= now;

            let ds = deck_map
                .entry(c.deck.clone())
                .or_insert_with(|| DeckSummary {
                    name: c.deck.clone(),
                    total: 0,
                    due: 0,
                    new_count: 0,
                    review_count: 0,
                });
            ds.total += 1;
            if is_due {
                ds.due += 1;
            }
            if c.state == STATE_NEW {
                ds.new_count += 1;
            } else if c.state == STATE_REVIEW {
                ds.review_count += 1;
            }

            if !deck.is_empty() && c.deck != deck {
                continue;
            }

            stats.total_cards += 1;
            if is_due {
                stats.due_now += 1;
            }
            match c.state.as_str() {
                STATE_NEW => stats.new_count += 1,
                STATE_LEARNING | STATE_RELEARNING => stats.learning_count += 1,
                STATE_REVIEW => stats.review_count += 1,
                _ => {}
            }

            let mut card_r = 0.0;
            if c.stability > 0.0 {
                let elapsed = match c.last_review_at {
                    Some(last) if now > last => {
                        (now - last).num_milliseconds() as f64 / 86_400_000.0
                    }
                    _ => 0.0,
                };
                card_r = fsrs::retrievability(elapsed, c.stability);
                r_sum += card_r;
                r_count += 1;
            }

            if is_due && due_items.len() < limit {
                let previews = fsrs::preview_intervals(&c.fsrs_state(), now);
                due_items.push(QueueItem {
                    card: c,
                    retrievability: (card_r * 1000.0).round() / 1000.0,
                    previews,
                });
            }
        }

        if r_count > 0 {
            stats.avg_retrievability = ((r_sum / f64::from(r_count)) * 1000.0).round() / 1000.0;
        }

        let mut decks: Vec<DeckSummary> = deck_map.into_values().collect();
        decks.sort_by(|a, b| b.due.cmp(&a.due).then_with(|| a.name.cmp(&b.name)));
        stats.decks = decks;

        // Count reviews today (UTC) and calculate consecutive review day streak.
        let day_rows: Vec<(NaiveDate, i32)> = sqlx::query_as(
            "SELECT (reviewed_at AT TIME ZONE 'UTC')::date AS day, COUNT(*)::int
		FROM retention_review_logs
		WHERE workspace_id = $1 AND user_id = $2
		GROUP BY day
		ORDER BY day DESC
		LIMIT 365",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let today = now.date_naive();
        let mut days = Vec::with_capacity(day_rows.len());
        for (day, cnt) in day_rows {
            if day == today {
                stats.reviewed_today = cnt;
            }
            days.push(day);
        }
        stats.streak_days = compute_streak(&days, today);

        Ok(QueueResponse {
            due: due_items,
            stats,
        })
    }

    /// Atomically updates a card's FSRS-5 state and records a review log.
    pub async fn review_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        card_id: Uuid,
        rating: Rating,
        duration_ms: i32,
    ) -> Result<ReviewResult, AppError> {
        let duration_ms = duration_ms.clamp(0, 3_600_000);
        let now = Utc::now();

        let mut tx = self.pool.begin().await.map_err(internal)?;
        let before: Card = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "SELECT {CARD_COLS}
			FROM retention_cards
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			FOR UPDATE"
        )))
        .bind(card_id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?
        .ok_or_else(AppError::not_found)?
        .into();

        let sched = fsrs::schedule(&before.fsrs_state(), rating, now);

        let after: Card = sqlx::query_as::<_, RetentionCard>(sqlx::AssertSqlSafe(format!(
            "UPDATE retention_cards
			SET state = $4, stability = $5, difficulty = $6, elapsed_days = $7,
			    scheduled_days = $8, reps = $9, lapses = $10, due_at = $11,
			    last_review_at = $12, updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING {CARD_COLS}"
        )))
        .bind(card_id)
        .bind(ws)
        .bind(user_id)
        .bind(&sched.state)
        .bind(sched.stability)
        .bind(sched.difficulty)
        .bind(sched.elapsed_days)
        .bind(sched.scheduled_days)
        .bind(sched.reps)
        .bind(sched.lapses)
        .bind(sched.due_at)
        .bind(sched.last_review_at)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?
        .into();

        let log = sqlx::query_as::<_, RetentionReviewLog>(
            "INSERT INTO retention_review_logs
			  (card_id, workspace_id, user_id, rating, state_before, state_after,
			   stability_before, stability_after, difficulty_before, difficulty_after,
			   elapsed_days, scheduled_days, duration_ms, reviewed_at)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
			RETURNING id, card_id, workspace_id, user_id, rating, state_before, state_after,
			          stability_before, stability_after, difficulty_before, difficulty_after,
			          elapsed_days, scheduled_days, duration_ms, reviewed_at",
        )
        .bind(card_id)
        .bind(ws)
        .bind(user_id)
        .bind(rating.as_i16())
        .bind(&before.state)
        .bind(&sched.state)
        .bind(before.stability)
        .bind(sched.stability)
        .bind(before.difficulty)
        .bind(sched.difficulty)
        .bind(sched.elapsed_days)
        .bind(sched.scheduled_days)
        .bind(duration_ms)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;

        Ok(ReviewResult {
            previews: fsrs::preview_intervals(&after.fsrs_state(), now),
            card: after,
            log: log.into(),
            next_interval: fsrs::format_interval(sched.interval),
        })
    }

    /// Imports a Guided Learning course's checks into FSRS-5 flashcards under
    /// deck `course.topic`, deduplicating by (course_id, lesson_key, front).
    pub async fn seed_cards_from_course(
        &self,
        ws: Uuid,
        user_id: Uuid,
        course_id: Uuid,
    ) -> Result<SeedCourseResult, AppError> {
        let course = sqlx::query_as::<_, LearningCourse>(
            "SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id FROM learning_courses WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(course_id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(AppError::not_found)?;
        let lessons = sqlx::query_as::<_, LearningLesson>(
            "SELECT id, course_id, seq, unit_seq, key, title, objectives, prereqs, minutes, status, body, issues FROM learning_lessons WHERE course_id = $1 ORDER BY seq",
        )
        .bind(course.id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let checks = sqlx::query_as::<_, LearningCheck>(
            "SELECT k.id, k.lesson_id, k.seq, k.objective, k.kind, k.prompt, k.options, k.answer, k.rubric, k.explanation, k.sources FROM learning_checks k JOIN learning_lessons l ON l.id = k.lesson_id WHERE l.course_id = $1 ORDER BY l.seq, k.seq",
        )
        .bind(course.id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let lesson_by_id: HashMap<Uuid, &LearningLesson> =
            lessons.iter().map(|l| (l.id, l)).collect();

        let mut deck = course.topic.trim().to_string();
        if deck.is_empty() {
            deck = "General".to_string();
        }
        let deck = truncate_runes(&deck, MAX_DECK_RUNES);

        let existing_rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT lesson_key, front
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2 AND course_id = $3",
        )
        .bind(ws)
        .bind(user_id)
        .bind(course.id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut existing: HashSet<String> = existing_rows
            .into_iter()
            .map(|(lk, fr)| format!("{lk}\0{fr}"))
            .collect();

        let mut res = SeedCourseResult {
            deck: deck.clone(),
            ..SeedCourseResult::default()
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        for chk in &checks {
            let (lesson_key, lesson_title) = lesson_by_id
                .get(&chk.lesson_id)
                .map_or(("", ""), |l| (l.key.as_str(), l.title.as_str()));
            let front = chk.prompt.trim();
            if front.is_empty() {
                continue;
            }
            let key = format!("{lesson_key}\0{front}");
            if existing.contains(&key) {
                res.skipped += 1;
                continue;
            }
            let mut back_parts: Vec<&str> = Vec::new();
            let ans = chk.answer.trim();
            if !ans.is_empty() {
                back_parts.push(ans);
            }
            let exp = chk.explanation.trim();
            if !exp.is_empty() {
                back_parts.push(exp);
            }
            let rub = chk.rubric.trim();
            let rubric_line = format!("Rubric: {rub}");
            if !rub.is_empty() && back_parts.is_empty() {
                back_parts.push(rub);
            } else if !rub.is_empty() {
                back_parts.push(&rubric_line);
            }
            let mut back = back_parts.join("\n\n");
            if back.is_empty() {
                back = chk.objective.trim().to_string();
            }
            if back.is_empty() {
                continue;
            }
            let hint = first_non_empty(&[lesson_title, &chk.objective]);
            let Ok(input) = normalize_card_input(CreateCardInput {
                deck: deck.clone(),
                front: front.to_string(),
                back,
                hint,
                tags: vec!["course".to_string(), lesson_key.to_string()],
                source_kind: "course".to_string(),
                source_id: course.id.to_string(),
                source_title: course.topic.clone(),
                annotation_id: None,
                course_id: Some(course.id),
                lesson_key: lesson_key.to_string(),
            }) else {
                continue;
            };
            let c = insert_card(&mut *tx, ws, user_id, &input).await?;
            existing.insert(key);
            res.created += 1;
            res.cards.push(c);
        }
        tx.commit().await.map_err(internal)?;
        Ok(res)
    }

    /// Converts a Deep Reader highlight into an FSRS-5 flashcard.
    pub async fn create_card_from_annotation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        annotation_id: Uuid,
        front: &str,
        back: &str,
        deck: &str,
    ) -> Result<Card, AppError> {
        let ann = self.get_annotation(ws, user_id, annotation_id).await?;
        let resolved_deck = first_non_empty(&[deck, &ann.source_title, "General"]);
        let mut resolved_front = front.trim().to_string();
        if resolved_front.is_empty() {
            resolved_front = if !ann.note.is_empty() {
                ann.note.clone()
            } else if !ann.source_title.is_empty() {
                format!("What key concept is highlighted in {}?", ann.source_title)
            } else {
                "Recall this highlighted passage:".to_string()
            };
        }
        let mut resolved_back = back.trim().to_string();
        if resolved_back.is_empty() {
            resolved_back = ann.quote.clone();
            if !ann.note.is_empty() && resolved_front != ann.note {
                resolved_back = format!("{}\n\nNote: {}", ann.quote, ann.note);
            }
        }
        self.create_card(
            ws,
            user_id,
            CreateCardInput {
                deck: resolved_deck,
                front: resolved_front,
                back: resolved_back,
                tags: vec!["reader".to_string(), ann.source_kind.clone()],
                source_kind: ann.source_kind,
                source_id: ann.source_id,
                source_title: ann.source_title,
                annotation_id: Some(ann.id),
                ..CreateCardInput::default()
            },
        )
        .await
    }
}

/// Consecutive review days ending today (or yesterday), from `days_desc`
/// (newest first).
pub(crate) fn compute_streak(days_desc: &[NaiveDate], today: NaiveDate) -> i32 {
    let Some(&newest) = days_desc.first() else {
        return 0;
    };
    let mut expected = today;
    if newest == today.pred_opt().unwrap_or(today) {
        expected = newest;
    } else if newest != today {
        return 0;
    }
    let mut streak = 0;
    for &d in days_desc {
        if d == expected {
            streak += 1;
            expected = expected.pred_opt().unwrap_or(expected);
        } else if d < expected {
            break;
        }
    }
    streak
}
