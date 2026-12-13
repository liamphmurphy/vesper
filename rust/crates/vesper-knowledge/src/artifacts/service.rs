//! Port of `server/internal/artifacts/service.go`.
//!
//! The domain service for PRDs, specs, ADRs, reports and designs: versioned
//! markdown in Postgres, binary files in object storage, outlines extracted
//! from headings, and agent read tracking.
//!
//! Go passes a `*store.Queries` that is a pool or a transaction; here the
//! functions that run inside the caller's transaction take
//! `&mut PgConnection` (`&mut *tx`). [`Service`] methods that own their
//! transaction open one on `pool`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio::io::{AsyncRead, AsyncReadExt};
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Artifact, ArtifactVersion};

use super::mockup::{MOCKUP_CONTENT_TYPE, REVIEW_PENDING, is_svg, svg_text, valid_svg};
use super::mockup_normalize::normalize_mockup_svg;
use super::mockup_profile::validate_mockup_profile;
use super::outline::{outline, plain_text, summary};
use super::page_changes::page_changes;
use super::properties::{
    Properties, decode_properties, derived_note_path, index_properties, lock_note_paths,
    normalize_properties, rename_note_title_tx, tags, valid_page_title,
};
use super::wordcount::count_words;
use super::{MAX_MARKDOWN_BYTES, go_quote};
use crate::links::resolve::ARTIFACT_COLUMNS;
use crate::links::{self, SOURCE_ARTIFACT, Source};

/// The artifact types a person or agent can create.
pub const TYPES: &[&str] = &["prd", "spec", "adr", "report", "design", "note", "mockup"];

/// Version states. Suggested versions are agent edits to shared notes waiting
/// for a person; they never become current on their own.
pub const PUBLISHED: &str = "published";
pub const SUGGESTED: &str = "suggested";
pub const REJECTED: &str = "rejected";

/// Bounds uploads to object storage.
pub const MAX_FILE_BYTES: i64 = 25 << 20;

/// `artifact_versions` columns in the order of `store.ArtifactVersion`.
pub(crate) const VERSION_COLUMNS: &str = "id, artifact_id, seq, label, body_md, blob_key, filename, content_type, size_bytes, note, created_by_type, created_by_id, created_at, state, based_on_version_id, decided_by_id, decided_at, review_state, reviewed_by_user_id, reviewed_at, review_note, review_pins, properties, changes, source_canvas_version_id, review_snapshot_key, review_snapshot_renderer, review_snapshot_sha256, word_count";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The artifact service. `blobs` is the object store for uploaded files and
/// review snapshots; without it, file uploads fail.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub blobs: Option<Arc<blob::Store>>,
    pub bucket: String,
}

/// The author of an artifact or version.
#[derive(Debug, Clone)]
pub struct Actor {
    /// `user` or `agent`.
    pub kind: String,
    pub id: Uuid,
}

/// An uploaded file, already spooled so its size is known.
pub struct File {
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub body: Box<dyn AsyncRead + Send + Sync + Unpin>,
}

/// Exactly one of a markdown body or a file.
#[derive(Default)]
pub struct Content {
    pub body_md: Option<String>,
    pub file: Option<File>,
}

impl Content {
    pub fn markdown(body: impl Into<String>) -> Self {
        Self {
            body_md: Some(body.into()),
            file: None,
        }
    }
}

#[derive(Default)]
pub struct NewArtifact {
    /// Trusted person-only creation override; never exposed to agent tools.
    pub audience: String,
    pub properties: Option<Value>,
    /// Notes only: `Payments/Ledger/Rollback runbook`.
    pub path: String,
    pub r#type: String,
    pub title: String,
    pub summary: String,
    pub version_label: String,
    pub content: Content,
    /// Keeps an existing ADR's number on import; `None` takes the next one.
    pub number: Option<i32>,
    /// [`SUGGESTED`] for a note an agent proposes but may not publish: it has
    /// no current version until a person accepts it.
    pub state: String,
}

#[derive(Default)]
pub struct NewVersion {
    /// `None` inherits the current version's.
    pub properties: Option<Value>,
    pub label: String,
    pub note: String,
    pub content: Content,
    /// Defaults to published. A suggested version is stored without becoming
    /// current; `based_on` records the version it was written against.
    pub state: String,
    pub based_on: Option<Uuid>,
}

/// Whether an upload should be stored as text.
pub fn is_markdown(name: &str, content_type: &str) -> bool {
    let ext = path_ext(name).to_lowercase();
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    ext == ".md" || ext == ".markdown" || ct == "text/markdown" || ct == "text/x-markdown"
}

/// Go's `path.Ext`.
pub(crate) fn path_ext(p: &str) -> &str {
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

/// Go's `path.Base`.
pub(crate) fn path_base(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let p = p.trim_end_matches('/');
    if p.is_empty() {
        return "/";
    }
    p.rsplit('/').next().unwrap_or(p)
}

/// Content ready to store: markdown text or an uploaded blob.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub properties: Option<Value>,
    pub body: Option<String>,
    pub blob_key: Option<String>,
    pub filename: Option<String>,
    pub content_type: String,
    pub size: i64,
}

/// Deletes an uploaded blob when the caller's transaction fails.
#[derive(Default)]
pub struct BlobCleanup(Option<(Arc<blob::Store>, String, String)>);

impl BlobCleanup {
    pub async fn run(self) {
        if let Some((store, bucket, key)) = self.0 {
            let _ = store.delete(&bucket, &key).await;
        }
    }
}

/// Validates content, reads markdown files into text and uploads other
/// files. The returned cleanup deletes an uploaded blob if the caller's
/// transaction fails.
async fn resolve_content(
    blobs: Option<&Arc<blob::Store>>,
    bucket: &str,
    ws: Uuid,
    typ: &str,
    mut c: Content,
) -> Result<(Resolved, BlobCleanup), AppError> {
    let noop = BlobCleanup::default;
    if c.body_md.is_some() == c.file.is_some() {
        return Err(AppError::invalid(
            "content",
            "send exactly one of body_md or file",
        ));
    }
    let mockup = typ == "mockup";
    if mockup
        && let Some(f) = &c.file
        && !is_svg(&f.name, &f.content_type)
    {
        return Err(AppError::invalid("file", "mockups are SVG files"));
    }
    if let Some(f) = c
        .file
        .take_if(|f| mockup || is_markdown(&f.name, &f.content_type))
    {
        if f.size > MAX_MARKDOWN_BYTES as i64 {
            return Err(AppError::invalid("file", "text files are limited to 2 MB"));
        }
        let mut buf = Vec::new();
        f.body
            .take(MAX_MARKDOWN_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .await
            .map_err(AppError::internal)?;
        // Go converts bytes to a string without checking UTF-8, then rejects
        // invalid text below; lossy conversion would hide it, so reject here.
        let text = String::from_utf8(buf)
            .map_err(|_| AppError::invalid("body_md", "must be UTF-8 text"))?;
        c = Content {
            body_md: Some(text),
            file: None,
        };
    }
    if let Some(raw) = c.body_md {
        let body = raw.replace("\r\n", "\n");
        // A Knowledge page may be empty, as a new note in Obsidian is; every
        // other artifact needs text. write_note still refuses an empty body,
        // so a persona can't blank a page.
        if body.trim().is_empty() && typ != "note" {
            return Err(AppError::invalid("body_md", "is empty"));
        }
        if body.len() > MAX_MARKDOWN_BYTES {
            return Err(AppError::invalid("body_md", "is limited to 2 MB"));
        }
        if mockup {
            // Every new version must conform to profile v1, so simple CSS is
            // rewritten first and the rewritten source is what's stored.
            let body = normalize_mockup_svg(&body)?;
            valid_svg(&body)?;
            validate_mockup_profile(&body)?;
            let size = body.len() as i64;
            return Ok((
                Resolved {
                    body: Some(body),
                    content_type: MOCKUP_CONTENT_TYPE.to_owned(),
                    size,
                    ..Resolved::default()
                },
                noop(),
            ));
        }
        let size = body.len() as i64;
        return Ok((
            Resolved {
                body: Some(body),
                content_type: "text/markdown".to_owned(),
                size,
                ..Resolved::default()
            },
            noop(),
        ));
    }

    let Some(f) = c.file else {
        return Err(AppError::invalid(
            "content",
            "send exactly one of body_md or file",
        ));
    };
    if f.size <= 0 {
        return Err(AppError::invalid("file", "is empty"));
    }
    if f.size > MAX_FILE_BYTES {
        return Err(AppError::invalid("file", "files are limited to 25 MB"));
    }
    let Some(store) = blobs else {
        return Err(AppError::internal("artifacts: no blob store configured"));
    };
    let name = safe_filename(&f.name);
    let key = format!("{ws}/{}/{name}", Uuid::new_v4());
    let ct = if f.content_type.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        f.content_type.clone()
    };
    store
        .put(bucket, &key, f.body, f.size as u64, &ct)
        .await
        .map_err(AppError::internal)?;
    let cleanup = BlobCleanup(Some((store.clone(), bucket.to_owned(), key.clone())));
    Ok((
        Resolved {
            blob_key: Some(key),
            filename: Some(name),
            content_type: ct,
            size: f.size,
            ..Resolved::default()
        },
        cleanup,
    ))
}

fn safe_filename(name: &str) -> String {
    let name = path_base(&name.replace('\\', "/")).to_owned();
    let mut cleaned = String::new();
    let mut in_run = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            cleaned.push(c);
            in_run = false;
        } else if !in_run {
            cleaned.push('-');
            in_run = true;
        }
    }
    let mut name = cleaned.trim_matches(['-', '.']).to_owned();
    if name.is_empty() {
        return "file".to_owned();
    }
    if name.len() > 120 {
        let ext = path_ext(&name).to_owned();
        name.truncate(120usize.saturating_sub(ext.len()));
        name.push_str(&ext);
    }
    name
}

fn default_title(r: &Resolved, given: &str, file_name: &str) -> String {
    let t = given.trim();
    if !t.is_empty() {
        return t.to_owned();
    }
    if let Some(body) = &r.body
        && r.content_type != MOCKUP_CONTENT_TYPE
        && let Some(s) = outline(body).into_iter().find(|s| s.level == 1)
    {
        return s.heading;
    }
    if !file_name.is_empty() {
        let base = path_base(file_name);
        return base
            .strip_suffix(path_ext(file_name))
            .unwrap_or(base)
            .to_owned();
    }
    String::new()
}

fn valid_title(t: &str) -> Result<String, AppError> {
    let t = t.trim();
    if t.is_empty() {
        return Err(AppError::invalid(
            "title",
            "is required (or start the document with a # heading)",
        ));
    }
    if t.chars().count() > 300 {
        return Err(AppError::invalid("title", "must be at most 300 characters"));
    }
    Ok(t.to_owned())
}

async fn get_version(
    conn: &mut PgConnection,
    id: Uuid,
    artifact_id: Uuid,
    ws: Uuid,
) -> Result<ArtifactVersion, AppError> {
    let cols = VERSION_COLUMNS
        .split(", ")
        .map(|c| format!("v.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT {cols} FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id \
         WHERE artifact_visible(a.audience, a.owner_user_id, $4::uuid) AND v.id = $1 AND v.artifact_id = $2 AND a.workspace_id = $3"
    );
    sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(artifact_id)
        .bind(ws)
        .bind(pageview::from().user_id)
        .fetch_one(conn)
        .await
        .map_err(db)
}

/// Inserts a version and extracts its outline. Published versions become
/// current and have their `[[links]]` indexed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn write_version(
    conn: &mut PgConnection,
    a: &Artifact,
    mut r: Resolved,
    label: &str,
    note: &str,
    by: &Actor,
    summary_text: &str,
    state: &str,
    based_on: Option<Uuid>,
) -> Result<ArtifactVersion, AppError> {
    let state = if state.is_empty() { PUBLISHED } else { state };
    let review = (a.r#type == "mockup").then_some(REVIEW_PENDING);
    if r.properties.is_none()
        && let Some(cur) = a.current_version_id
    {
        let cur = get_version(&mut *conn, cur, a.id, a.workspace_id).await?;
        r.properties = Some(cur.properties);
    }
    if let Some(raw) = &r.properties {
        let Value::Object(p) = raw else {
            return Err(AppError::invalid("properties", "must be an object"));
        };
        r.properties = Some(normalize_properties(p)?);
    }
    let word_count = match &r.body {
        Some(b) if a.r#type != "mockup" => count_words(b),
        _ => 0,
    };
    let sql = format!(
        "INSERT INTO artifact_versions (artifact_id, seq, label, body_md, blob_key, filename, content_type, size_bytes, word_count, note, created_by_type, created_by_id, state, based_on_version_id, review_state, properties) \
         VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM artifact_versions WHERE artifact_id = $1), $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, coalesce($15::jsonb, '{{}}'::jsonb)) \
         RETURNING {VERSION_COLUMNS}"
    );
    let mut v = sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(a.id)
        .bind(label)
        .bind(&r.body)
        .bind(&r.blob_key)
        .bind(&r.filename)
        .bind(&r.content_type)
        .bind(r.size)
        .bind(word_count as i32)
        .bind(note)
        .bind(&by.kind)
        .bind(by.id)
        .bind(state)
        .bind(based_on)
        .bind(review)
        .bind(&r.properties)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    if a.r#type == "note"
        && let Some(body) = &r.body
        && (by.kind == "agent" || state == SUGGESTED)
    {
        let mut old_body = String::new();
        let mut old_props = Properties::new();
        if let Some(cur) = a.current_version_id {
            let base = get_version(&mut *conn, cur, a.id, a.workspace_id).await?;
            if let Some(b) = base.body_md {
                old_body = b;
            }
            old_props = decode_properties(&base.properties);
        }
        let changes = serde_json::to_value(page_changes(
            &old_body,
            body,
            &old_props,
            &decode_properties(&v.properties),
            note,
        ))
        .map_err(AppError::internal)?;
        let sql = format!(
            "UPDATE artifact_versions v SET changes = $1, review_state = $2 \
             FROM artifacts a WHERE v.id = $3 AND a.id = v.artifact_id \
             AND a.workspace_id = $4 \
             AND artifact_visible(a.audience, a.owner_user_id, $5::uuid) RETURNING {}",
            VERSION_COLUMNS
                .split(", ")
                .map(|c| format!("v.{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        v = sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(changes)
            .bind("pending")
            .bind(v.id)
            .bind(a.workspace_id)
            .bind(pageview::from().user_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
    }
    if let Some(body) = &r.body
        && a.r#type != "mockup"
    {
        for (i, sec) in outline(body).iter().enumerate() {
            insert_section(
                &mut *conn,
                v.id,
                i as i32 + 1,
                sec.level,
                &sec.anchor,
                &sec.heading,
            )
            .await?;
        }
    }
    if let Some(body) = &r.body
        && a.r#type == "note"
    {
        let mut ids: Vec<String> = links::blocks(body).into_keys().collect();
        ids.sort();
        for (i, id) in ids.iter().enumerate() {
            let anchor = format!("^{id}");
            insert_section(&mut *conn, v.id, 100_000 + i as i32, 6, &anchor, &anchor).await?;
        }
        add_asset_refs(&mut *conn, a, &v, body).await?;
    }
    if state != PUBLISHED {
        return Ok(v);
    }
    make_current(conn, a, &v, summary_text).await?;
    Ok(v)
}

async fn insert_section(
    conn: &mut PgConnection,
    version_id: Uuid,
    position: i32,
    level: i32,
    anchor: &str,
    heading: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO artifact_sections (version_id, position, level, anchor, heading) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(version_id)
    .bind(position)
    .bind(level)
    .bind(anchor)
    .bind(heading)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Records the knowledge assets a note version embeds.
async fn add_asset_refs(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
    body: &str,
) -> Result<(), AppError> {
    let viewer = pageview::from().user_id;
    for r in links::parse(body) {
        let asset_id: Uuid;
        if let Some(raw) = r.target.strip_prefix("attachment:") {
            let Ok(id) = Uuid::parse_str(raw.split('/').next().unwrap_or("")) else {
                continue;
            };
            let found: Option<Uuid> = sqlx::query_scalar(
                "SELECT k.id FROM knowledge_assets k \
                 WHERE k.id=$1 AND k.workspace_id=$2 \
                 AND (k.owner_user_id=$3::uuid OR EXISTS ( \
                  SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id=r.version_id JOIN artifacts a ON a.id=v.artifact_id \
                  WHERE r.asset_id=k.id AND artifact_visible(a.audience,a.owner_user_id,$3::uuid))) FOR KEY SHARE OF k",
            )
            .bind(id)
            .bind(a.workspace_id)
            .bind(viewer)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            if found.is_none() {
                continue;
            }
            asset_id = id;
        } else if r.embed && r.anchor.is_empty() && !r.target.contains(':') {
            let normalized = r.target.replace('\\', "/");
            let mut candidate = normalized.trim();
            if candidate.len() >= "attachments/".len()
                && candidate[..candidate.floor_char_boundary("attachments/".len())]
                    .eq_ignore_ascii_case("attachments/")
            {
                candidate = &candidate["attachments/".len()..];
            }
            if candidate.is_empty() || candidate.contains('/') || !candidate.contains('.') {
                continue;
            }
            let found: Option<Uuid> = sqlx::query_scalar(
                "SELECT k.id FROM knowledge_assets k \
                 WHERE k.workspace_id = $1 \
                 AND lower(k.filename) = lower($2::text) \
                 AND (k.owner_user_id = $3::uuid OR EXISTS ( \
                  SELECT 1 FROM page_asset_refs r JOIN artifact_versions v ON v.id = r.version_id JOIN artifacts a ON a.id = v.artifact_id \
                  WHERE r.asset_id = k.id AND artifact_visible(a.audience, a.owner_user_id, $3::uuid))) \
                 ORDER BY (k.owner_user_id = $3::uuid) DESC, k.created_at DESC, k.id \
                 LIMIT 1",
            )
            .bind(a.workspace_id)
            .bind(candidate)
            .bind(viewer)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
            let Some(id) = found else { continue };
            asset_id = id;
        } else {
            continue;
        }
        sqlx::query(
            "INSERT INTO page_asset_refs(version_id,asset_id) \
             SELECT v.id,k.id FROM artifact_versions v JOIN artifacts a ON a.id=v.artifact_id \
             JOIN knowledge_assets k ON k.id=$1 AND k.workspace_id=a.workspace_id \
             WHERE v.id=$2 AND artifact_visible(a.audience,a.owner_user_id,$3::uuid) \
             AND (k.owner_user_id=$3::uuid OR EXISTS (SELECT 1 FROM page_asset_refs r JOIN artifact_versions ov ON ov.id=r.version_id JOIN artifacts oa ON oa.id=ov.artifact_id WHERE r.asset_id=k.id AND artifact_visible(oa.audience,oa.owner_user_id,$3::uuid))) \
             ON CONFLICT DO NOTHING",
        )
        .bind(asset_id)
        .bind(v.id)
        .bind(viewer)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}

/// Points the artifact at a version, refreshes its search text and summary,
/// and re-indexes the links it contains.
async fn make_current(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
    summary_text: &str,
) -> Result<(), AppError> {
    index_properties(&mut *conn, a, v).await?;
    let mut summary_text = summary_text.to_owned();
    let mockup = a.r#type == "mockup";
    let search = if let (true, Some(body)) = (mockup, &v.body_md) {
        svg_text(body)
    } else if let Some(body) = &v.body_md {
        let mut s = plain_text(body);
        if a.r#type == "note" {
            s.push('\n');
            s.push_str(&tags(&decode_properties(&v.properties), body).join(" "));
        }
        if summary_text.is_empty() || a.r#type == "note" {
            summary_text = summary(body);
        }
        s
    } else if let Some(f) = &v.filename {
        f.clone()
    } else {
        String::new()
    };
    sqlx::query("UPDATE artifacts SET current_version_id = $2, search_text = $3, summary = $4 WHERE id = $1")
        .bind(a.id)
        .bind(v.id)
        .bind(search)
        .bind(summary_text)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    let body = match (&v.body_md, mockup) {
        (Some(b), false) => b.as_str(),
        _ => "",
    };
    links::index(
        &mut *conn,
        a.workspace_id,
        &Source {
            kind: SOURCE_ARTIFACT.to_owned(),
            id: a.id,
            version_id: Some(v.id),
        },
        body,
    )
    .await?;
    if a.r#type == "note" {
        links::resolve_pending(conn, a.workspace_id).await?;
    }
    Ok(())
}

/// Makes a stored (suggested) version current. The caller marks the version
/// published and holds the artifact lock.
pub async fn publish(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
) -> Result<(), AppError> {
    make_current(conn, a, v, &a.summary).await
}

/// A step that runs in the same transaction as [`Service::create_then`].
pub type ThenFn<'a> = Box<
    dyn for<'c> FnOnce(&'c mut PgConnection, &'c Artifact) -> BoxFuture<'c, Result<(), AppError>>
        + Send
        + 'a,
>;

async fn locked_note_paths(conn: &mut PgConnection, ws: Uuid) -> Result<(), AppError> {
    lock_note_paths(conn, ws).await
}

impl Service {
    /// Stores a new artifact and its first version.
    pub async fn create(
        &self,
        ws: Uuid,
        by: &Actor,
        input: NewArtifact,
    ) -> Result<Artifact, AppError> {
        self.create_then(ws, by, input, None).await
    }

    /// [`Service::create`] plus a step that runs in the same transaction (for
    /// example attaching the new artifact to a ticket). If it fails, nothing
    /// is created and an uploaded blob is cleaned up.
    pub async fn create_then(
        &self,
        ws: Uuid,
        by: &Actor,
        mut input: NewArtifact,
        then: Option<ThenFn<'_>>,
    ) -> Result<Artifact, AppError> {
        if !TYPES.contains(&input.r#type.as_str()) {
            return Err(AppError::invalid(
                "type",
                format!("must be one of {}", TYPES.join(", ")),
            ));
        }
        if input.r#type != "note" && !input.path.is_empty() {
            return Err(AppError::invalid("path", "only notes have a path"));
        }
        if input.r#type == "note"
            && let Some(f) = &input.content.file
            && !is_markdown(&f.name, &f.content_type)
        {
            return Err(AppError::invalid("file", "notes are markdown"));
        }
        let content = std::mem::take(&mut input.content);
        let file_name = content.file.as_ref().map(|f| f.name.clone());
        let (r, cleanup) = self.resolve(ws, &input.r#type, content).await?;
        let out = self
            .create_in_tx(ws, by, &input, r, file_name.as_deref().unwrap_or(""), then)
            .await;
        if out.is_err() {
            cleanup.run().await;
        }
        out
    }

    async fn create_in_tx(
        &self,
        ws: Uuid,
        by: &Actor,
        input: &NewArtifact,
        r: Resolved,
        file_name: &str,
        then: Option<ThenFn<'_>>,
    ) -> Result<Artifact, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        if input.r#type == "note" {
            locked_note_paths(&mut tx, ws).await?;
        }
        let a = create_artifact(&mut tx, ws, by, input, r, file_name).await?;
        if let Some(then) = then {
            then(&mut tx, &a).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(a)
    }

    async fn resolve(
        &self,
        ws: Uuid,
        typ: &str,
        c: Content,
    ) -> Result<(Resolved, BlobCleanup), AppError> {
        resolve_content(self.blobs.as_ref(), &self.bucket, ws, typ, c).await
    }

    /// Creates a markdown note inside the caller's transaction. `metadata`
    /// supplies the display title and versioned frontmatter when creating a
    /// page through the lightweight wiki save path.
    #[allow(clippy::too_many_arguments)] // mirrors Go's CreateNoteTx(ctx, q, ws, by, path, body, state, metadata...)
    pub async fn create_note_tx(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        by: &Actor,
        path: &str,
        body: &str,
        state: &str,
        metadata: Option<NoteMetadata>,
    ) -> Result<Artifact, AppError> {
        let mut input = NewArtifact {
            r#type: "note".into(),
            path: path.into(),
            state: state.into(),
            ..NewArtifact::default()
        };
        if let Some(m) = metadata {
            input.title = m.title;
            input.properties = m.properties;
            input.audience = m.audience;
        }
        // Markdown: nothing to clean up.
        let (r, _) = self.resolve(ws, "note", Content::markdown(body)).await?;
        create_artifact(conn, ws, by, &input, r, "").await
    }

    /// Creates a mockup from SVG source inside the caller's transaction.
    pub async fn create_mockup_tx(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        by: &Actor,
        title: &str,
        svg: &str,
    ) -> Result<Artifact, AppError> {
        let input = NewArtifact {
            r#type: "mockup".into(),
            title: title.into(),
            ..NewArtifact::default()
        };
        // Text: nothing to clean up.
        let (r, _) = self.resolve(ws, "mockup", Content::markdown(svg)).await?;
        create_artifact(conn, ws, by, &input, r, "").await
    }

    /// Makes new content current. Labels default to `v<seq>`.
    pub async fn add_version(
        &self,
        ws: Uuid,
        by: &Actor,
        id: Uuid,
        mut input: NewVersion,
    ) -> Result<Artifact, AppError> {
        let content = std::mem::take(&mut input.content);
        let cur = self.get_artifact(id, ws).await?.ok_or(AppError::NotFound)?;
        let (r, cleanup) = self.resolve(ws, &cur.r#type, content).await?;
        let out = self
            .add_version_in_tx(ws, by, id, &cur.r#type, r, &input)
            .await;
        if out.is_err() {
            cleanup.run().await;
        }
        out
    }

    async fn add_version_in_tx(
        &self,
        ws: Uuid,
        by: &Actor,
        id: Uuid,
        typ: &str,
        r: Resolved,
        input: &NewVersion,
    ) -> Result<Artifact, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        if typ == "note" {
            locked_note_paths(&mut tx, ws).await?;
        }
        let a = lock_artifact(&mut tx, id, ws)
            .await?
            .ok_or(AppError::NotFound)?;
        add_version_tx(&mut tx, &a, r, by, input).await?;
        tx.commit().await.map_err(db)?;
        Ok(a)
    }

    async fn get_artifact(&self, id: Uuid, ws: Uuid) -> Result<Option<Artifact>, AppError> {
        let sql = format!(
            "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $3::uuid) AND id = $1 AND workspace_id = $2"
        );
        sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(ws)
            .bind(pageview::from().user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    /// Updates an artifact's title and/or summary. Renaming a note also moves
    /// its path.
    pub async fn update_meta(
        &self,
        ws: Uuid,
        id: Uuid,
        p: MetaPatch,
    ) -> Result<Artifact, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_note_paths(&mut tx, ws).await?;
        let mut cur = lock_artifact(&mut tx, id, ws)
            .await?
            .ok_or(AppError::NotFound)?;
        let mut title = cur.title.clone();
        let mut summary_text = cur.summary.clone();
        if let Some(t) = &p.title {
            if cur.r#type == "note" {
                cur = rename_note_title_tx(&mut tx, cur, t).await?;
                title = cur.title.clone();
            } else {
                title = valid_title(t)?;
            }
        }
        if let Some(s) = &p.summary {
            summary_text = s.trim().to_owned();
        }
        let sql = format!(
            "UPDATE artifacts SET title = $2, summary = $3 WHERE id = $1 RETURNING {ARTIFACT_COLUMNS}"
        );
        let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(cur.id)
            .bind(title)
            .bind(summary_text)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(a)
    }
}

/// Title and frontmatter for [`Service::create_note_tx`].
#[derive(Debug, Clone, Default)]
pub struct NoteMetadata {
    pub audience: String,
    pub title: String,
    pub properties: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct MetaPatch {
    pub title: Option<String>,
    pub summary: Option<String>,
}

async fn lock_artifact(
    conn: &mut PgConnection,
    id: Uuid,
    ws: Uuid,
) -> Result<Option<Artifact>, AppError> {
    let sql = format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE id = $1 AND workspace_id = $2 AND artifact_visible(audience, owner_user_id, $3::uuid) FOR UPDATE"
    );
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(ws)
        .bind(pageview::from().user_id)
        .fetch_optional(conn)
        .await
        .map_err(db)
}

async fn create_artifact(
    conn: &mut PgConnection,
    ws: Uuid,
    by: &Actor,
    input: &NewArtifact,
    mut r: Resolved,
    file_name: &str,
) -> Result<Artifact, AppError> {
    r.properties = input.properties.clone();
    let mut note_path: Option<String> = None;
    let title;
    if input.r#type == "note" {
        let mut path = input.path.clone();
        if path.is_empty() {
            path = derived_note_path(&mut *conn, ws, &input.title).await?;
        }
        let p = valid_note_path(&path)?;
        let mut t = links::title_of(&p).to_owned();
        if !input.title.is_empty() {
            t = input.title.clone();
        }
        title = valid_page_title(&t)?;
        note_path = Some(p);
    } else {
        title = valid_title(&default_title(&r, &input.title, file_name))?;
    }
    let mut label = input.version_label.trim().to_owned();
    if label.is_empty() {
        label = "v1".to_owned();
    }
    let viewer = pageview::from().user_id;
    if let Some(p) = &note_path {
        let (audience, _) = note_audience(p, &input.audience);
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM artifacts a \
             WHERE a.workspace_id=$1 AND a.type='note' AND lower(a.path)=lower($2) \
             AND artifact_visible(a.audience, a.owner_user_id, $3::uuid) \
             AND (($4::text='private' AND a.audience='private' AND a.owner_user_id=$3::uuid) \
                  OR ($4::text<>'private' AND a.audience<>'private')) \
             AND ($5::uuid IS NULL OR a.id<>$5))::bool",
        )
        .bind(ws)
        .bind(p)
        .bind(viewer)
        .bind(&audience)
        .bind(None::<Uuid>)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        if taken {
            return Err(AppError::invalid(
                "path",
                format!("a page called {} already exists", go_quote(p)),
            ));
        }
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM artifact_aliases al JOIN artifacts a ON a.id=al.artifact_id WHERE al.workspace_id = $1 AND lower(al.path) = lower($2) AND al.kind = 'alias' AND artifact_visible(a.audience,a.owner_user_id,$3::uuid))",
        )
        .bind(ws)
        .bind(p)
        .bind(viewer)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        if taken {
            return Err(AppError::invalid(
                "path",
                format!("{} is another page's frontmatter alias", go_quote(p)),
            ));
        }
    }

    let mut number: Option<i32> = None;
    if input.number.is_some() && input.r#type != "adr" {
        return Err(AppError::invalid("number", "only ADRs are numbered"));
    }
    if input.r#type == "adr" {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('artifact-numbering:' || $1::uuid::text, 0))")
            .bind(ws)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
        if let Some(n) = input.number {
            if n < 1 {
                return Err(AppError::invalid("number", "must be positive"));
            }
            let taken: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM artifacts WHERE workspace_id = $1 AND type = 'adr' AND number = $2)",
            )
            .bind(ws)
            .bind(n)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
            if taken {
                return Err(AppError::invalid(
                    "number",
                    format!("ADR-{n:03} already exists"),
                ));
            }
            number = Some(n);
        } else {
            let n: i32 = sqlx::query_scalar(
                "SELECT (coalesce(max(number), 0) + 1)::int FROM artifacts WHERE workspace_id = $1 AND type = 'adr'",
            )
            .bind(ws)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
            number = Some(n);
        }
    }
    let (mut audience, mut owner) = ("shared".to_owned(), None);
    if let Some(p) = &note_path {
        (audience, owner) = note_audience(p, &input.audience);
    }

    let sql = format!(
        "INSERT INTO artifacts (workspace_id, type, title, number, summary, author_type, author_id, path, audience, owner_user_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING {ARTIFACT_COLUMNS}"
    );
    let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ws)
        .bind(&input.r#type)
        .bind(&title)
        .bind(number)
        .bind(input.summary.trim())
        .bind(&by.kind)
        .bind(by.id)
        .bind(&note_path)
        .bind(&audience)
        .bind(owner)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    if input.state == SUGGESTED {
        label = "suggestion".to_owned();
    }
    write_version(
        &mut *conn,
        &a,
        r,
        &label,
        "",
        by,
        &a.summary,
        &input.state,
        None,
    )
    .await?;
    if input.state == SUGGESTED {
        return Ok(a); // nothing to resolve to until a person accepts it
    }
    // Notes already resolve pending aliases when their version is published.
    if input.r#type == "note" {
        return Ok(a);
    }
    // Ghost links naming this artifact now resolve to it.
    links::resolve_pending(conn, ws).await?;
    Ok(a)
}

/// Adds a version to a locked artifact in the caller's transaction. Labels
/// count published versions: a suggestion accepted later is relabelled then.
pub async fn add_version_tx(
    conn: &mut PgConnection,
    a: &Artifact,
    mut r: Resolved,
    by: &Actor,
    input: &NewVersion,
) -> Result<ArtifactVersion, AppError> {
    if a.r#type == "note" && r.body.is_none() {
        return Err(AppError::invalid("file", "notes are markdown"));
    }
    if a.r#type == "mockup" && (r.body.is_none() || r.content_type != MOCKUP_CONTENT_TYPE) {
        return Err(AppError::invalid("content", "mockups take SVG text"));
    }
    let mut label = input.label.trim().to_owned();
    if label.is_empty() {
        let n: i32 = sqlx::query_scalar(
            "SELECT count(*)::int FROM artifact_versions WHERE artifact_id = $1 AND state = 'published' AND label <> 'suggestion'",
        )
        .bind(a.id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        label = format!("v{}", n + 1);
        if input.state == SUGGESTED {
            label = "suggestion".to_owned();
        }
    }
    r.properties = input.properties.clone();
    write_version(
        conn,
        a,
        r,
        &label,
        input.note.trim(),
        by,
        &a.summary,
        &input.state,
        input.based_on,
    )
    .await
}

/// Validates a markdown body for [`add_version_tx`].
pub async fn markdown(body: &str) -> Result<Resolved, AppError> {
    let (r, _) = resolve_content(None, "", Uuid::nil(), "", Content::markdown(body)).await?;
    Ok(r)
}

/// Validates SVG source for [`add_version_tx`].
pub async fn mockup(body: &str) -> Result<Resolved, AppError> {
    let (r, _) = resolve_content(None, "", Uuid::nil(), "mockup", Content::markdown(body)).await?;
    Ok(r)
}

/// Normalizes a wiki path and checks it can be linked to.
pub fn valid_note_path(p: &str) -> Result<String, AppError> {
    let p = links::normalize_path(p);
    if p.is_empty() {
        return Err(AppError::invalid(
            "path",
            "is required, e.g. Payments/Rollback runbook",
        ));
    }
    if p.contains(['[', ']', '#', '|', '^']) {
        return Err(AppError::invalid(
            "path",
            "can't contain [ ] # | or ^, which would break [[links]] to it",
        ));
    }
    if p.chars().count() > 300 {
        return Err(AppError::invalid("path", "must be at most 300 characters"));
    }
    if p.matches('/').count() > 8 {
        return Err(AppError::invalid("path", "can be at most 9 levels deep"));
    }
    if p.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(AppError::invalid("path", "can't contain . or .. segments"));
    }
    Ok(p)
}

/// Logs an agent reading the current version, optionally one section by
/// anchor.
pub async fn record_read(
    conn: &mut PgConnection,
    a: &Artifact,
    agent_id: Uuid,
    run_id: Option<Uuid>,
    anchor: &str,
    at: Option<DateTime<Utc>>,
) -> Result<(), AppError> {
    let Some(version) = a.current_version_id else {
        return Err(AppError::invalid("artifact", "has no content"));
    };
    let mut section: Option<Uuid> = None;
    if !anchor.is_empty() {
        let sec: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM artifact_sections WHERE version_id = $1 AND anchor = $2",
        )
        .bind(version)
        .bind(anchor)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?;
        match sec {
            Some(id) => section = Some(id),
            None => {
                return Err(AppError::invalid(
                    "section",
                    format!("no section {} in this version", go_quote(anchor)),
                ));
            }
        }
    }
    sqlx::query(
        "INSERT INTO artifact_reads (version_id, section_id, agent_id, run_id, read_at) \
         VALUES ($1, $2, $3, $4, coalesce($5::timestamptz, now()))",
    )
    .bind(version)
    .bind(section)
    .bind(agent_id)
    .bind(run_id)
    .bind(at)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// The human ID for numbered types: `ADR-012`.
pub fn display_id(typ: &str, number: Option<i32>) -> Option<String> {
    match (typ, number) {
        ("adr", Some(n)) => Some(format!("ADR-{n:03}")),
        _ => None,
    }
}

/// Chooses a new note's audience from trusted request identity. Overrides are
/// validated by the person-only save service. Agent namespaces always
/// determine their own audience, including on publication/move.
pub fn note_audience(path: &str, override_audience: &str) -> (String, Option<Uuid>) {
    let p = path.to_lowercase();
    if p.starts_with("agents/") || p.starts_with("patterns/proposed/") {
        return ("agent".to_owned(), None);
    }
    let mut owner = pageview::from().user_id;
    let mut audience = if owner.is_some() { "private" } else { "shared" }.to_owned();
    if !override_audience.is_empty() {
        audience = override_audience.to_owned();
    }
    if audience != "private" {
        owner = None;
    }
    (audience, owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::mockup::tests::WIREFRAME;
    use std::io::Cursor;
    use vesper_db::{identity, seed, testdb};

    struct Fixture {
        db: testdb::TestDb,
        svc: Service,
        blobs: Arc<blob::Store>,
        _dir: tempfile::TempDir,
        ws: Uuid,
        maya: Actor,
        atlas: Uuid,
    }

    async fn setup() -> Option<Fixture> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        seed::run(&db.pool, &seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("test-hash".to_string())
        })
        .await
        .expect("seed");
        let u = identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("seeded local user");
        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            dir.path(),
            vec!["artifacts".to_owned()],
        ));
        // The Go test uses agents.EnsureAssistant; the agents package is not
        // ported here, so insert the row it would create.
        let atlas: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Atlas', 'atlas') RETURNING id",
        )
        .bind(u.workspace_id)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        Some(Fixture {
            svc: Service {
                pool: db.pool.clone(),
                blobs: Some(blobs.clone()),
                bucket: "artifacts".into(),
            },
            blobs,
            _dir: dir,
            ws: u.workspace_id,
            maya: Actor {
                kind: "user".into(),
                id: u.id,
            },
            atlas,
            db,
        })
    }

    impl Fixture {
        async fn artifact(&self, id: Uuid) -> Artifact {
            self.svc
                .get_artifact(id, self.ws)
                .await
                .expect("get artifact")
                .expect("artifact exists")
        }

        async fn current(&self, id: Uuid) -> ArtifactVersion {
            let a = self.artifact(id).await;
            let mut conn = self.db.pool.acquire().await.expect("conn");
            get_version(
                &mut conn,
                a.current_version_id.expect("current"),
                a.id,
                self.ws,
            )
            .await
            .expect("version")
        }

        async fn outline(&self, id: Uuid) -> Vec<(String, i32)> {
            let a = self.artifact(id).await;
            sqlx::query_as(
                "SELECT anchor, level FROM artifact_sections WHERE version_id = $1 ORDER BY position",
            )
            .bind(a.current_version_id)
            .fetch_all(&self.db.pool)
            .await
            .expect("sections")
        }

        async fn blob_count(&self) -> usize {
            self.blobs.list("artifacts").await.map_or(0, |l| l.len())
        }

        async fn close(self) {
            self.db.close().await;
        }
    }

    fn new(typ: &str, title: &str, body: &str) -> NewArtifact {
        NewArtifact {
            r#type: typ.into(),
            title: title.into(),
            content: Content::markdown(body),
            ..NewArtifact::default()
        }
    }

    fn file(name: &str, ct: &str, body: &str) -> File {
        File {
            name: name.into(),
            content_type: ct.into(),
            size: body.len() as i64,
            body: Box::new(Cursor::new(body.as_bytes().to_vec())),
        }
    }

    fn is_invalid<T>(r: &Result<T, AppError>) -> bool {
        matches!(r, Err(AppError::Invalid { .. }))
    }

    #[tokio::test]
    async fn create_markdown_extracts_outline_and_defaults() {
        let Some(f) = setup().await else { return };
        let a = f
            .svc
            .create(
                f.ws,
                &f.maya,
                NewArtifact {
                    r#type: "spec".into(),
                    content: Content::markdown("# Payout batching spec\n\nBatch payouts per merchant via the zephyr scheduler.\n\n## Scheduling\n\n## Failure handling\n"),
                    ..NewArtifact::default()
                },
            )
            .await
            .expect("create");
        assert_eq!(a.title, "Payout batching spec");
        let got = f.outline(a.id).await;
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[1].0, "scheduling");
        assert_eq!(got[2].1, 2);
        let a = f.artifact(a.id).await;
        assert_eq!(
            a.summary,
            "Batch payouts per merchant via the zephyr scheduler."
        );
        let hits: Vec<Uuid> = vesper_search::search(
            &f.db.pool,
            vesper_search::SearchRequest::new(f.ws, "zephyr")
                .kinds([vesper_search::Kind::Artifact]),
        )
        .await
        .expect("search")
        .hits
        .into_iter()
        .map(|h| h.id)
        .collect();
        assert_eq!(hits, vec![a.id], "full-text search over contents");
        f.close().await;
    }

    #[tokio::test]
    async fn adrs_are_numbered_in_order() {
        let Some(f) = setup().await else { return };
        let mut nums = Vec::new();
        for title in ["Use River for jobs", "Use SSE for realtime"] {
            let a = f
                .svc
                .create(f.ws, &f.maya, new("adr", title, "Decision."))
                .await
                .expect("create adr");
            nums.push(a.number.expect("number"));
        }
        // Go's demo seed holds ADR-012, so its numbering starts at 13; the
        // seed isn't ported, so this one starts at 1.
        assert_eq!(nums, vec![1, 2]);
        assert_eq!(display_id("adr", Some(nums[0])).as_deref(), Some("ADR-001"));
        assert_eq!(display_id("spec", Some(1)), None);
        // Imports keep their number, and a taken number is rejected.
        let mut imported = new("adr", "Imported", "x");
        imported.number = Some(7);
        let a = f
            .svc
            .create(f.ws, &f.maya, imported)
            .await
            .expect("explicit");
        assert_eq!(a.number, Some(7));
        let mut dup = new("adr", "Dup", "x");
        dup.number = Some(7);
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, dup).await),
            "duplicate ADR number accepted"
        );
        let mut zero = new("adr", "Zero", "x");
        zero.number = Some(0);
        assert!(is_invalid(&f.svc.create(f.ws, &f.maya, zero).await));
        let mut spec = new("spec", "Numbered", "x");
        spec.number = Some(3);
        assert!(is_invalid(&f.svc.create(f.ws, &f.maya, spec).await));
        f.close().await;
    }

    #[tokio::test]
    async fn reads_are_recorded_and_versions_labelled() {
        let Some(f) = setup().await else { return };
        let a = f
            .svc
            .create(
                f.ws,
                &f.maya,
                new("prd", "Payouts PRD", "## Goals\n\n## Risks\n"),
            )
            .await
            .expect("create");
        let a = f.artifact(a.id).await;
        let mut conn = f.db.pool.acquire().await.expect("conn");
        for _ in 0..3 {
            record_read(&mut conn, &a, f.atlas, None, "risks", None)
                .await
                .expect("read");
        }
        assert!(is_invalid(
            &record_read(&mut conn, &a, f.atlas, None, "missing", None)
                .await
                .map(|()| 0)
        ));
        drop(conn);
        f.svc
            .add_version(
                f.ws,
                &f.maya,
                a.id,
                NewVersion {
                    content: Content::markdown("## Goals\n\n## Scope\n\n## Risks\n"),
                    ..NewVersion::default()
                },
            )
            .await
            .expect("add version");
        let got = f.outline(a.id).await;
        assert_eq!(got.len(), 3);
        assert_eq!(got[2].0, "risks");
        let reads: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM artifact_reads r JOIN artifact_sections s ON s.id = r.section_id WHERE s.anchor = 'risks'",
        )
        .fetch_one(&f.db.pool)
        .await
        .expect("reads");
        assert_eq!(reads, 3);
        let labels: Vec<String> = sqlx::query_scalar(
            "SELECT label FROM artifact_versions WHERE artifact_id = $1 ORDER BY seq DESC",
        )
        .bind(a.id)
        .fetch_all(&f.db.pool)
        .await
        .expect("versions");
        assert_eq!(labels, vec!["v2", "v1"]);
        f.close().await;
    }

    #[tokio::test]
    async fn files_go_to_object_storage() {
        let Some(f) = setup().await else { return };
        let pdf = "%PDF-1.7 fake";
        let mut input = NewArtifact {
            r#type: "design".into(),
            ..NewArtifact::default()
        };
        input.content.file = Some(file("../Checkout flow v2.pdf", "application/pdf", pdf));
        let a = f.svc.create(f.ws, &f.maya, input).await.expect("create");
        assert_eq!(a.title, "Checkout flow v2");
        let v = f.current(a.id).await;
        assert!(v.body_md.is_none());
        assert_eq!(v.filename.as_deref(), Some("Checkout-flow-v2.pdf"));
        let key = v.blob_key.expect("blob key");
        let mut obj = f.blobs.get("artifacts", &key).await.expect("blob stored");
        let mut got = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut obj.body, &mut got)
            .await
            .expect("read blob");
        assert_eq!(got, pdf);

        // A markdown upload is stored as text, not as a blob.
        let note = "# Upload notes\n\n## Steps\n";
        let mut input = NewArtifact {
            r#type: "spec".into(),
            ..NewArtifact::default()
        };
        input.content.file = Some(file("notes.md", "application/octet-stream", note));
        let m = f.svc.create(f.ws, &f.maya, input).await.expect("create md");
        assert_eq!(f.outline(m.id).await.len(), 2);
        assert_eq!(
            f.blob_count().await,
            1,
            "markdown upload should be outlined text"
        );
        f.close().await;
    }

    #[tokio::test]
    async fn failed_create_removes_uploaded_blob() {
        let Some(f) = setup().await else { return };
        let mut input = NewArtifact {
            r#type: "design".into(),
            ..NewArtifact::default()
        };
        input.content.file = Some(file("x.png", "image/png", "png"));
        let r = f.svc.create(Uuid::new_v4(), &f.maya, input).await;
        assert!(r.is_err(), "create with unknown workspace should fail");
        assert_eq!(f.blob_count().await, 0, "orphaned blob left behind");
        f.close().await;
    }

    #[tokio::test]
    async fn content_validation() {
        let Some(f) = setup().await else { return };
        let mut both = new("spec", "t", "");
        both.content = Content {
            body_md: Some("x".into()),
            file: Some(file("a.png", "", "a")),
        };
        let mut neither = new("spec", "t", "");
        neither.content = Content::default();
        for (name, input) in [
            ("neither", neither),
            ("both", both),
            ("blank", new("spec", "t", "   \n")),
            ("type", new("memo", "t", "x")),
            ("title", new("spec", "", "no heading here")),
            ("path on non-note", {
                let mut n = new("spec", "t", "x");
                n.path = "A/B".into();
                n
            }),
        ] {
            let r = f.svc.create(f.ws, &f.maya, input).await;
            assert!(is_invalid(&r), "{name}: want validation error, got {r:?}");
        }
        f.close().await;
    }

    #[tokio::test]
    async fn create_mockup() {
        let Some(f) = setup().await else { return };
        let a = f
            .svc
            .create(f.ws, &f.maya, new("mockup", "Checkout", WIREFRAME))
            .await
            .expect("create mockup");
        let v = f.current(a.id).await;
        // The style attribute is rewritten into presentation attributes
        // (profile v1); nothing else about the source changes.
        let normalized = WIREFRAME.replacen(r#" style="fill:#fff""#, "", 1);
        assert_eq!(v.body_md.as_deref(), Some(normalized.as_str()));
        assert_eq!(v.content_type, "image/svg+xml");
        assert_eq!(v.review_state.as_deref(), Some("pending"));
        assert!(f.outline(a.id).await.is_empty(), "a mockup has no outline");
        let hits = vesper_search::search(
            &f.db.pool,
            vesper_search::SearchRequest::new(f.ws, "zorblax")
                .kinds([vesper_search::Kind::Artifact]),
        )
        .await
        .expect("search")
        .hits
        .len();
        assert_eq!(hits, 1, "search over svg text");

        // An uploaded .svg is read into text like markdown.
        let mut input = NewArtifact {
            r#type: "mockup".into(),
            ..NewArtifact::default()
        };
        input.content.file = Some(file("login.svg", "image/svg+xml", WIREFRAME));
        let b = f.svc.create(f.ws, &f.maya, input).await.expect("svg file");
        assert_eq!(b.title, "login");
        let bv = f.current(b.id).await;
        assert!(bv.body_md.is_some() && bv.blob_key.is_none());
        assert_eq!(f.blob_count().await, 0, "svg file should be stored as text");

        // Anything else is rejected, as are unsafe documents and markdown versions.
        let mut png = new("mockup", "x", "");
        png.content = Content {
            body_md: None,
            file: Some(file("shot.png", "image/png", "abc")),
        };
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, png).await),
            "png accepted as a mockup"
        );
        let unsafe_svg = new("mockup", "x", r#"<svg onload="x()"/>"#);
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, unsafe_svg).await),
            "unsafe svg accepted"
        );
        let md_version = NewVersion {
            content: Content::markdown("# markdown"),
            ..NewVersion::default()
        };
        assert!(
            is_invalid(&f.svc.add_version(f.ws, &f.maya, a.id, md_version).await),
            "markdown accepted as a mockup version"
        );
        // Safe SVG outside profile v1 is refused with what to change.
        let blurred = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" filter="url(#f)"/></svg>"##;
        let r = f
            .svc
            .add_version(
                f.ws,
                &f.maya,
                a.id,
                NewVersion {
                    content: Content::markdown(blurred),
                    ..NewVersion::default()
                },
            )
            .await;
        match r {
            Err(e) => assert!(
                e.to_string().contains("attribute filter isn't allowed"),
                "{e}"
            ),
            Ok(_) => panic!("filter accepted as a mockup version"),
        }
        // Simple CSS is stored as presentation attributes.
        let styled = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\n  <style>.card { fill: #EEF2FF; stroke: #4F46E5 }</style>\n  <rect class=\"card\" width=\"10\" height=\"10\"/>\n</svg>";
        f.svc
            .add_version(
                f.ws,
                &f.maya,
                a.id,
                NewVersion {
                    content: Content::markdown(styled),
                    ..NewVersion::default()
                },
            )
            .await
            .expect("styled version");
        let v2 = f.current(a.id).await;
        assert_eq!(
            v2.body_md.as_deref(),
            Some(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\n  <rect width=\"10\" height=\"10\" fill=\"#EEF2FF\" stroke=\"#4F46E5\"/>\n</svg>"
            )
        );
        // An .svg design stays a blob...
        let mut input = NewArtifact {
            r#type: "design".into(),
            title: "Icon".into(),
            ..NewArtifact::default()
        };
        input.content.file = Some(file("i.svg", "image/svg+xml", "<svg>"));
        let d = f
            .svc
            .create(f.ws, &f.maya, input)
            .await
            .expect("design svg");
        assert!(
            f.current(d.id).await.blob_key.is_some(),
            "design svg should stay a blob"
        );
        // ...and an SVG file can be a new version of a design or a report.
        let r = f
            .svc
            .add_version(
                f.ws,
                &f.maya,
                d.id,
                NewVersion {
                    content: Content {
                        body_md: None,
                        file: Some(file("i2.svg", "image/svg+xml", "<svg>")),
                    },
                    ..NewVersion::default()
                },
            )
            .await;
        assert!(r.is_ok(), "svg file version of a design: {r:?}");
        f.close().await;
    }

    #[tokio::test]
    async fn notes_paths_aliases_and_suggestions() {
        let Some(f) = setup().await else { return };
        // A path is derived from the title, with numeric suffixes on collision.
        let mut n1 = new("note", "Rollback runbook", "Steps. See [[Later page]].\n");
        n1.content = Content::markdown("Steps. See [[Later page]].\n");
        let a = f.svc.create(f.ws, &f.maya, n1).await.expect("note");
        assert_eq!(a.path.as_deref(), Some("Rollback runbook"));
        let b = f
            .svc
            .create(f.ws, &f.maya, new("note", "Rollback runbook", "Again."))
            .await
            .expect("second note");
        assert_eq!(b.path.as_deref(), Some("Rollback runbook 2"));
        // An explicit path is validated and unique.
        let mut explicit = new("note", "", "x");
        explicit.path = "Payments/Ledger/Runbook".into();
        let c = f
            .svc
            .create(f.ws, &f.maya, explicit)
            .await
            .expect("explicit path");
        assert_eq!(
            (c.path.as_deref(), c.title.as_str()),
            (Some("Payments/Ledger/Runbook"), "Runbook")
        );
        let mut dup = new("note", "", "x");
        dup.path = "payments/ledger/runbook".into();
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, dup).await),
            "duplicate path"
        );
        let mut bad = new("note", "", "x");
        bad.path = "A/../B".into();
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, bad).await),
            "dotted path"
        );
        // A note may be empty.
        assert!(
            f.svc
                .create(f.ws, &f.maya, new("note", "Blank", ""))
                .await
                .is_ok()
        );

        // The ghost link in the first note resolves once its target exists.
        async fn ghost(f: &Fixture, src: Uuid) -> String {
            sqlx::query_scalar::<_, String>(
                "SELECT target_kind FROM knowledge_links WHERE source_id = $1 AND target_text = 'Later page'",
            )
            .bind(src)
            .fetch_one(&f.db.pool)
            .await
            .expect("link")
        }
        assert_eq!(ghost(&f, a.id).await, "unresolved");
        f.svc
            .create(f.ws, &f.maya, new("note", "Later page", "Here."))
            .await
            .expect("later page");
        assert_eq!(ghost(&f, a.id).await, "artifact");

        // Renaming a note moves its path, keeps the old one as an alias, and
        // links to the old name still resolve.
        let renamed = f
            .svc
            .update_meta(
                f.ws,
                a.id,
                MetaPatch {
                    title: Some("Rollback guide".into()),
                    summary: Some(" Short. ".into()),
                },
            )
            .await
            .expect("rename");
        assert_eq!(
            (renamed.path.as_deref(), renamed.title.as_str()),
            (Some("Rollback guide"), "Rollback guide")
        );
        assert_eq!(renamed.summary, "Short.");
        let aliases: Vec<(String, String)> =
            sqlx::query_as("SELECT path, kind FROM artifact_aliases WHERE artifact_id = $1")
                .bind(a.id)
                .fetch_all(&f.db.pool)
                .await
                .expect("aliases");
        assert_eq!(
            aliases,
            vec![("Rollback runbook".to_owned(), "moved".to_owned())]
        );
        // A non-note title is validated, not moved.
        let spec = f
            .svc
            .create(f.ws, &f.maya, new("spec", "S", "x"))
            .await
            .expect("spec");
        let r = f
            .svc
            .update_meta(
                f.ws,
                spec.id,
                MetaPatch {
                    title: Some("  ".into()),
                    summary: None,
                },
            )
            .await;
        assert!(is_invalid(&r));
        assert!(matches!(
            f.svc
                .update_meta(f.ws, Uuid::new_v4(), MetaPatch::default())
                .await,
            Err(AppError::NotFound)
        ));

        // Frontmatter tags and aliases are indexed on publication, and an
        // alias can't shadow another page's path.
        let mut with_props = new("note", "Tagged", "Body #inline\n");
        with_props.properties =
            Some(serde_json::json!({"tags": ["Work"], "aliases": ["Old tagged"]}));
        let t = f
            .svc
            .create(f.ws, &f.maya, with_props)
            .await
            .expect("tagged");
        let tags: Vec<String> =
            sqlx::query_scalar("SELECT tag FROM page_tags WHERE artifact_id = $1 ORDER BY tag")
                .bind(t.id)
                .fetch_all(&f.db.pool)
                .await
                .expect("tags");
        assert_eq!(tags, vec!["inline", "work"]);
        let mut clash = new("note", "Clash", "x");
        clash.properties = Some(serde_json::json!({"aliases": ["Tagged"]}));
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, clash).await),
            "alias shadowing a path"
        );
        let mut taken = new("note", "Old tagged", "x");
        taken.path = "Old tagged".into();
        assert!(
            is_invalid(&f.svc.create(f.ws, &f.maya, taken).await),
            "path shadowing an alias"
        );

        // An agent's edit is stored as a suggestion with a diff: it never
        // becomes current by itself.
        let agent = Actor {
            kind: "agent".into(),
            id: f.atlas,
        };
        let before = f.artifact(c.id).await.current_version_id;
        f.svc
            .add_version(
                f.ws,
                &agent,
                c.id,
                NewVersion {
                    content: Content::markdown("y\n"),
                    state: SUGGESTED.into(),
                    based_on: before,
                    note: "tweak".into(),
                    ..NewVersion::default()
                },
            )
            .await
            .expect("suggest");
        assert_eq!(f.artifact(c.id).await.current_version_id, before);
        let (label, state, review, changes): (String, String, Option<String>, serde_json::Value) = sqlx::query_as(
            "SELECT label, state, review_state, changes FROM artifact_versions WHERE artifact_id = $1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(c.id)
        .fetch_one(&f.db.pool)
        .await
        .expect("suggested version");
        assert_eq!(
            (label.as_str(), state.as_str(), review.as_deref()),
            ("suggestion", "suggested", Some("pending"))
        );
        assert_eq!(changes[0]["kind"], "body");
        assert_eq!(changes[0]["before"], "x");
        assert_eq!(changes[0]["after"], "y\n");
        // A suggested note starts with no current version.
        let mut proposed = new("note", "Proposed", "Idea.");
        proposed.state = SUGGESTED.into();
        let p = f
            .svc
            .create(f.ws, &agent, proposed)
            .await
            .expect("proposed");
        assert!(f.artifact(p.id).await.current_version_id.is_none());
        // A person accepting it publishes the stored version.
        let vid: Uuid =
            sqlx::query_scalar("SELECT id FROM artifact_versions WHERE artifact_id = $1")
                .bind(p.id)
                .fetch_one(&f.db.pool)
                .await
                .expect("version id");
        sqlx::query("UPDATE artifact_versions SET state = 'published' WHERE id = $1")
            .bind(vid)
            .execute(&f.db.pool)
            .await
            .expect("mark published");
        let mut conn = f.db.pool.acquire().await.expect("conn");
        let v = get_version(&mut conn, vid, p.id, f.ws)
            .await
            .expect("version");
        publish(&mut conn, &f.artifact(p.id).await, &v)
            .await
            .expect("publish");
        drop(conn);
        assert_eq!(f.artifact(p.id).await.current_version_id, Some(vid));
        f.close().await;
    }

    #[tokio::test]
    async fn note_audience_follows_viewer_and_namespace() {
        assert_eq!(
            note_audience("Agents/Atlas/Notes", "private"),
            ("agent".to_owned(), None)
        );
        assert_eq!(
            note_audience("Patterns/Proposed/X", ""),
            ("agent".to_owned(), None)
        );
        assert_eq!(note_audience("Plain", ""), ("shared".to_owned(), None));
        let me = Uuid::new_v4();
        let (aud, owner) = pageview::person(me, async { note_audience("Plain", "") }).await;
        assert_eq!((aud.as_str(), owner), ("private", Some(me)));
        let (aud, owner) = pageview::person(me, async { note_audience("Plain", "shared") }).await;
        assert_eq!((aud.as_str(), owner), ("shared", None));
    }

    #[tokio::test]
    async fn markdown_helpers_and_filenames() {
        let r = markdown("a\r\nb").await.expect("markdown");
        assert_eq!(r.body.as_deref(), Some("a\nb"));
        assert_eq!(r.content_type, "text/markdown");
        assert!(is_invalid(&markdown("  ").await));
        assert!(is_invalid(&mockup("<svg onload=\"x\"/>").await));
        assert_eq!(
            safe_filename("../Checkout flow v2.pdf"),
            "Checkout-flow-v2.pdf"
        );
        assert_eq!(safe_filename("///"), "file");
        assert_eq!(
            safe_filename(&format!("{}.pdf", "a".repeat(200))).len(),
            120
        );
        assert!(is_markdown("a.MD", "") && is_markdown("a", "text/markdown; charset=utf-8"));
        assert!(!is_markdown("a.txt", "text/plain"));
        assert_eq!(path_ext("a/b.c/d"), "");
        assert_eq!(path_base("a/b/"), "b");
        assert_eq!(valid_note_path(" A//B.md ").as_deref().ok(), Some("A/B"));
        for bad in ["", "a#b", "a|b", "a^b", "a/./b", &"x/".repeat(10)] {
            assert!(is_invalid(&valid_note_path(bad)), "{bad}");
        }
    }
}
