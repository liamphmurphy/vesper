//! Port of `server/internal/wiki/pages.go`: the page table (filtered,
//! paged list of notes), saved queries, and opening a page by id or path.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Artifact, ArtifactVersion};
use vesper_search::{Kind, SearchRequest};

use super::queries::{db, get_artifact, get_artifact_version};
use crate::artifacts::{Properties, decode_properties, normalize_properties};
use crate::links::{self, KIND_ARTIFACT};

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PageQuery {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tag: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audience: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Properties>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links_to: Option<Uuid>,
    #[serde(skip_serializing_if = "is_false")]
    pub orphans: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub unresolved: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub include_agent: bool,
    /// document, sheet, deck or design (see [`page_kind_for`]); empty keeps every kind.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub limit: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PageRow {
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub audience: String,
    pub summary: String,
    pub properties: Properties,
    #[serde(rename = "updated_at")]
    pub updated: DateTime<Utc>,
    #[serde(rename = "version_id")]
    pub version: Option<Uuid>,
    pub pending: i32,
    pub unresolved: i32,
    pub word_count: i32,
    /// What the page holds: document, a sheet whose body is `sheet_workbook_id`,
    /// or a deck or design whose body is `canvas_id`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canvas_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_workbook_id: Option<Uuid>,
}

/// What a page linked to a canvas of `canvas_kind` holds: a deck, a design,
/// else a document.
pub fn page_kind(canvas_kind: &str) -> &str {
    match canvas_kind {
        "deck" | "design" => canvas_kind,
        _ => "document",
    }
}

/// What a Knowledge page holds given its linked canvas kind and workbook id.
pub fn page_kind_for(canvas_kind: &str, sheet_workbook_id: Option<Uuid>) -> &str {
    if sheet_workbook_id.is_some() {
        return "sheet";
    }
    page_kind(canvas_kind)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PageTable {
    pub columns: Vec<String>,
    pub rows: Vec<PageRow>,
    pub has_more: bool,
}

#[derive(sqlx::FromRow)]
struct QueryPagesRow {
    #[sqlx(flatten)]
    a: Artifact,
    properties: Value,
    word_count: i32,
    canvas_kind: String,
    unresolved: i32,
    pending: i32,
}

/// How many pages the text filter takes from the index; the table pages
/// through them newest first.
const MAX_TEXT_MATCHES: usize = 2000;

pub async fn query_pages(
    conn: &mut PgConnection,
    ws: Uuid,
    mut input: PageQuery,
) -> Result<PageTable, AppError> {
    if input.limit <= 0 {
        input.limit = 50;
    }
    input.limit = input.limit.min(200);
    input.offset = input.offset.max(0);
    match input.kind.as_str() {
        "" | "document" | "sheet" | "deck" | "design" => {}
        _ => {
            return Err(AppError::invalid(
                "kind",
                "kind is document, sheet, deck or design",
            ));
        }
    }
    let viewer = pageview::from();
    if let Some(id) = input.links_to
        && get_artifact(conn, ws, id, viewer.user_id).await?.is_none()
    {
        return Err(AppError::NotFound);
    }
    let props = match &input.properties {
        None => Value::Object(Properties::new()),
        Some(p) => normalize_properties(p)?,
    };
    // The text filter is the index's matches (partial words and typos too);
    // the SQL below still decides who may see them and orders by recency.
    let text = input.text.trim();
    let text_ids: Option<Vec<Uuid>> = if text.is_empty() {
        None
    } else {
        let mut req = SearchRequest::new(ws, text)
            .kinds([Kind::Artifact])
            .any_tags(["type:note".to_owned()])
            .limit(MAX_TEXT_MATCHES)
            .snippets(false)
            .typing();
        if let Some(u) = viewer.user_id {
            req = req.viewer(u);
        }
        if !(input.include_agent || viewer.include_agent) {
            req = req.exclude_tags(["audience:agent".to_owned()]);
        }
        let res = vesper_search::search_conn(conn, req)
            .await
            .map_err(AppError::internal)?;
        Some(res.hits.into_iter().map(|h| h.id).collect())
    };
    let rows = sqlx::query_as::<_, QueryPagesRow>(
        "SELECT a.id, a.workspace_id, a.type, a.title, a.number, a.summary, a.author_type, a.author_id, a.current_version_id, a.search_text, a.search, a.created_at, a.updated_at, a.path, a.audience, a.owner_user_id, a.persona_direct, a.persona_paused, a.chat_session_id, a.canvas_id, a.sheet_workbook_id, v.properties, v.word_count,
  coalesce((SELECT cv.kind FROM chat_canvases cv WHERE cv.id = a.canvas_id), '')::text AS canvas_kind,
  (SELECT count(*) FROM knowledge_links l WHERE l.source_kind = 'artifact' AND l.source_id = a.id AND l.target_kind = 'unresolved')::int AS unresolved,
  ((SELECT count(*) FROM artifact_versions s WHERE s.artifact_id = a.id AND (s.state = 'suggested' OR (s.created_by_type = 'agent' AND s.review_state = 'pending')))
   + CASE WHEN a.sheet_workbook_id IS NOT NULL THEN (SELECT count(*) FROM sheet_proposals sp WHERE sp.workbook_id = a.sheet_workbook_id AND sp.status = 'pending') ELSE 0 END)::int AS pending
FROM artifacts a JOIN artifact_versions v ON v.id = a.current_version_id
WHERE a.workspace_id = $1 AND a.type = 'note'
AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
AND ($3::boolean OR a.audience <> 'agent')
AND ($4::text = '' OR a.audience = $4)
AND ($5::text = '' OR starts_with(a.path, $5::text || '/'))
AND ($6::uuid[] IS NULL OR a.id = ANY($6::uuid[]))
AND ($7::text = '' OR EXISTS (SELECT 1 FROM page_tags t WHERE t.artifact_id = a.id AND t.tag = lower($7)))
AND v.properties @> $8::jsonb
AND ($9::timestamptz IS NULL OR a.updated_at >= $9)
AND ($10::timestamptz IS NULL OR a.updated_at < $10)
AND ($11::uuid IS NULL OR EXISTS (SELECT 1 FROM knowledge_links l WHERE l.source_kind = 'artifact' AND l.source_id = a.id AND l.target_id = $11))
AND (NOT $12::boolean OR NOT EXISTS (
 SELECT 1 FROM knowledge_links l WHERE (l.source_kind = 'artifact' AND l.source_id = a.id)
 OR (l.target_id = a.id AND (l.source_kind <> 'artifact' OR EXISTS (SELECT 1 FROM artifacts src WHERE src.id = l.source_id AND artifact_visible(src.audience,src.owner_user_id,$2::uuid))))))
AND (NOT $13::boolean OR EXISTS (SELECT 1 FROM knowledge_links l WHERE l.source_kind = 'artifact' AND l.source_id = a.id AND l.target_kind = 'unresolved'))
AND ($14::text = '' OR $14::text = CASE WHEN a.sheet_workbook_id IS NOT NULL THEN 'sheet' ELSE CASE coalesce((SELECT cv.kind FROM chat_canvases cv WHERE cv.id = a.canvas_id), '') WHEN 'deck' THEN 'deck' WHEN 'design' THEN 'design' ELSE 'document' END END)
ORDER BY a.updated_at DESC, a.id
LIMIT $16 OFFSET $15"
    )
    .bind(ws)
    .bind(viewer.user_id)
    .bind(input.include_agent || viewer.include_agent)
    .bind(&input.audience)
    .bind(input.folder.trim_matches('/'))
    .bind(text_ids.as_deref())
    .bind(input.tag.strip_prefix('#').unwrap_or(&input.tag))
    .bind(props)
    .bind(input.after)
    .bind(input.before)
    .bind(input.links_to)
    .bind(input.orphans)
    .bind(input.unresolved)
    .bind(&input.kind)
    .bind(input.offset as i32)
    .bind(input.limit as i32 + 1)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let mut out = PageTable {
        columns: ["title", "path", "audience", "properties", "updated_at"]
            .map(String::from)
            .to_vec(),
        rows: Vec::new(),
        has_more: false,
    };
    let limit = usize::try_from(input.limit).unwrap_or(50);
    let mut rows = rows;
    if rows.len() > limit {
        out.has_more = true;
        rows.truncate(limit);
    }
    for r in rows {
        let a = r.a;
        out.rows.push(PageRow {
            id: a.id,
            title: a.title,
            path: a.path.unwrap_or_default(),
            audience: a.audience,
            summary: a.summary,
            properties: decode_properties(&r.properties),
            updated: a.updated_at,
            version: a.current_version_id,
            pending: r.pending,
            unresolved: r.unresolved,
            word_count: r.word_count,
            kind: page_kind_for(&r.canvas_kind, a.sheet_workbook_id).to_owned(),
            canvas_id: a.canvas_id,
            sheet_workbook_id: a.sheet_workbook_id,
        });
    }
    Ok(out)
}

/// Saved queries are page properties, so they version, export and import with
/// the structure note instead of living in another store.
pub async fn saved_page_query(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
) -> Result<PageTable, AppError> {
    let viewer = pageview::from().user_id;
    let a = get_artifact(conn, ws, id, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    let Some(cur) = a.current_version_id else {
        return Err(AppError::NotFound);
    };
    let v = get_artifact_version(conn, ws, id, cur, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    let p = decode_properties(&v.properties);
    let q = p.get("query").cloned().unwrap_or(Value::Null);
    let parsed: Option<PageQuery> = match &q {
        Value::String(text) => serde_json::from_str(text).ok(),
        Value::Null => None,
        other => serde_json::from_value(other.clone()).ok(),
    };
    match parsed {
        Some(query) => query_pages(conn, ws, query).await,
        None => Err(AppError::invalid("query", "this page has no saved query")),
    }
}

/// Resolves ids as well as paths without exposing whether an inaccessible
/// private id exists.
pub async fn open_page(
    conn: &mut PgConnection,
    ws: Uuid,
    reference: &str,
) -> Result<(Artifact, ArtifactVersion), AppError> {
    let viewer = pageview::from().user_id;
    let a = if let Ok(id) = Uuid::parse_str(reference) {
        get_artifact(conn, ws, id, viewer).await?
    } else {
        let target = links::resolve(conn, ws, reference, "").await?;
        match target.id {
            Some(id) if target.kind == KIND_ARTIFACT => get_artifact(conn, ws, id, viewer).await?,
            _ => return Err(AppError::NotFound),
        }
    };
    let a = a.ok_or(AppError::NotFound)?;
    let Some(cur) = a.current_version_id.filter(|_| a.r#type == "note") else {
        return Err(AppError::NotFound);
    };
    let v = get_artifact_version(conn, ws, a.id, cur, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((a, v))
}

/// Like [`open_page`], but also finds a page that is only a suggestion so far
/// (no published version), so its review can be listed or withdrawn.
pub async fn open_page_for_review(
    conn: &mut PgConnection,
    ws: Uuid,
    reference: &str,
) -> Result<Artifact, AppError> {
    match open_page(conn, ws, reference).await {
        Err(AppError::NotFound) => {}
        other => return other.map(|(a, _)| a),
    }
    let viewer = pageview::from().user_id;
    let a = match Uuid::parse_str(reference) {
        Ok(id) => get_artifact(conn, ws, id, viewer).await?,
        Err(_) => {
            links::get_note_by_path(conn, ws, &links::normalize_path(reference), viewer).await?
        }
    };
    a.filter(|a| a.r#type == "note").ok_or(AppError::NotFound)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PagePatch {
    pub before: String,
    pub after: String,
    pub why: String,
}

/// A page's Knowledge app address.
pub fn page_url(id: Uuid, title: &str) -> String {
    format!("/knowledge/{id}/{}", links::slug(title))
}
