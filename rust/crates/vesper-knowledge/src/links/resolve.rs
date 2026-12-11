//! Port of `server/internal/links/resolve.go`.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Agent, Artifact};

use super::parse::{slug, trim_kind_prefix};

/// Target kinds stored in `knowledge_links.target_kind`.
pub const KIND_ARTIFACT: &str = "artifact";
pub const KIND_SECTION: &str = "section";
pub const KIND_AGENT: &str = "agent";
pub const KIND_UNRESOLVED: &str = "unresolved";

/// What a link points at, with enough to render it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Target {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// Section slug.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artifact_type: String,
    /// Notes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub display_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub href: String,
    /// Tickets.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Agents.
    #[serde(skip_serializing_if = "is_zero")]
    pub color_index: i32,
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

#[allow(clippy::expect_used)]
static ADR_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^ADR-([0-9]+)$").expect("adr id pattern"));

/// `artifacts` columns in the order of `store.Artifact`.
pub(crate) const ARTIFACT_COLUMNS: &str = "id, workspace_id, type, title, number, summary, author_type, author_id, current_version_id, search_text, search, created_at, updated_at, path, audience, owner_user_id, persona_direct, persona_paused, chat_session_id, canvas_id, sheet_workbook_id";

/// The wiki URL for a note path, one escaped segment per folder.
pub fn note_href(path: &str) -> String {
    let segs: Vec<String> = path
        .split('/')
        .map(|s| percent_encoding::utf8_percent_encode(s, PATH_SEGMENT).to_string())
        .collect();
    format!("/wiki/{}", segs.join("/"))
}

/// Go's `url.PathEscape`: everything but unreserved characters and
/// `$&+=:@` is escaped.
const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'=')
    .remove(b':')
    .remove(b'@');

/// Describes an artifact (and optionally one section of it).
pub fn artifact_target(a: &Artifact, anchor: &str) -> Target {
    let mut t = Target {
        kind: KIND_ARTIFACT.to_owned(),
        id: Some(a.id),
        title: a.title.clone(),
        artifact_type: a.r#type.clone(),
        ..Target::default()
    };
    match (&a.path, a.r#type.as_str()) {
        (Some(path), "note") => {
            t.path = path.clone();
            t.href = note_href(path);
        }
        _ => t.href = format!("/artifacts/{}", a.id),
    }
    if let (Some(n), "adr") = (a.number, a.r#type.as_str()) {
        t.display_id = format!("ADR-{n:03}");
    }
    if !anchor.is_empty() {
        t.kind = KIND_SECTION.to_owned();
        t.anchor = anchor.to_owned();
        t.href.push('#');
        t.href.push_str(anchor);
    }
    t
}

pub fn agent_target(a: &Agent) -> Target {
    Target {
        kind: KIND_AGENT.to_owned(),
        id: Some(a.id),
        title: a.name.clone(),
        display_id: format!("@{}", a.handle),
        href: format!("/agents/{}", a.handle),
        color_index: a.color_index,
        ..Target::default()
    }
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Finds what a link text points at. Order: `@agent`, `ADR-NNN`, note path,
/// note title, another artifact's title, then a renamed note's old path.
/// Nothing found is an unresolved (ghost) target.
pub async fn resolve(
    conn: &mut PgConnection,
    ws: Uuid,
    target: &str,
    anchor: &str,
) -> Result<Target, AppError> {
    // Links indexed before parse dropped the prefix are stored with it.
    let target = trim_kind_prefix(target.trim());
    let anchor = anchor.trim();
    let sl = if anchor.is_empty() {
        String::new()
    } else if anchor.starts_with('^') {
        anchor.to_owned()
    } else {
        slug(anchor)
    };
    let ghost = Target {
        kind: KIND_UNRESOLVED.to_owned(),
        title: target.to_owned(),
        ..Target::default()
    };
    if target.is_empty() {
        return Ok(ghost);
    }
    let viewer = pageview::from().user_id;

    if let Some(h) = target.strip_prefix('@') {
        let agent = sqlx::query_as::<_, Agent>(
            "SELECT id, workspace_id, name, handle, color_index, role, specialty, model, status, \
             max_concurrency, created_at, updated_at, current_definition_version_id, kind, \
             archived_at FROM agents WHERE workspace_id = $1 AND handle = $2 AND archived_at IS NULL",
        )
        .bind(ws)
        .bind(h.to_lowercase())
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?;
        return Ok(agent.map_or(ghost, |a| agent_target(&a)));
    }
    if let Some(m) = ADR_ID.captures(target) {
        // Go's Atoi saturates on overflow, then the int32 conversion wraps.
        let n = m[1].parse::<i64>().unwrap_or(i64::MAX) as i32;
        let sql = format!(
            "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $3::uuid) \
             AND workspace_id = $1 AND type = 'adr' AND number = $2"
        );
        let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(n)
            .bind(viewer)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
        if let Some(a) = a {
            return Ok(artifact_target(&a, &sl));
        }
    }
    let path = normalize_path(target);
    let a = get_note_by_path(&mut *conn, ws, &path, viewer).await?;
    if let Some(a) = a
        && a.current_version_id.is_some()
    {
        // A suggested page isn't there yet when it has no version.
        return Ok(artifact_target(&a, &sl));
    }
    // Several notes can share a title in different folders; the shortest path wins.
    let sql = format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $2::uuid) \
         AND workspace_id = $1 AND type = 'note' AND lower(title) = lower($3) \
         AND current_version_id IS NOT NULL \
         ORDER BY (audience = 'private') DESC, length(path), path"
    );
    let notes = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ws)
        .bind(viewer)
        .bind(target)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
    if let Some(n) = notes.first() {
        return Ok(artifact_target(n, &sl));
    }
    let sql = format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $2::uuid) \
         AND workspace_id = $1 AND type <> 'note' AND lower(title) = lower($3) \
         ORDER BY updated_at DESC LIMIT 1"
    );
    let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ws)
        .bind(viewer)
        .bind(target)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?;
    if let Some(a) = a {
        return Ok(artifact_target(&a, &sl));
    }
    let a = find_note_by_alias(&mut *conn, ws, &path, viewer).await?;
    Ok(a.map_or(ghost, |a| artifact_target(&a, &sl)))
}

/// `GetNoteByPath`: the note at `path` (case-insensitive) the viewer can see.
/// A private page wins over a shared one at the same path.
pub async fn get_note_by_path(
    conn: &mut PgConnection,
    ws: Uuid,
    path: &str,
    viewer: Option<Uuid>,
) -> Result<Option<Artifact>, AppError> {
    let sql = format!(
        "SELECT {ARTIFACT_COLUMNS} FROM artifacts WHERE artifact_visible(audience, owner_user_id, $2::uuid) \
         AND workspace_id = $1 AND type = 'note' AND lower(path) = lower($3) \
         ORDER BY (audience = 'private') DESC LIMIT 1"
    );
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ws)
        .bind(viewer)
        .bind(path)
        .fetch_optional(conn)
        .await
        .map_err(db)
}

/// `FindNoteByAlias`: the page a renamed or aliased `path` now belongs to.
pub async fn find_note_by_alias(
    conn: &mut PgConnection,
    ws: Uuid,
    path: &str,
    viewer: Option<Uuid>,
) -> Result<Option<Artifact>, AppError> {
    sqlx::query_as::<_, Artifact>(
        "SELECT ar.id, ar.workspace_id, ar.type, ar.title, ar.number, ar.summary, ar.author_type, \
         ar.author_id, ar.current_version_id, ar.search_text, ar.search, ar.created_at, ar.updated_at, \
         ar.path, ar.audience, ar.owner_user_id, ar.persona_direct, ar.persona_paused, \
         ar.chat_session_id, ar.canvas_id, ar.sheet_workbook_id \
         FROM artifact_aliases al JOIN artifacts ar ON ar.id = al.artifact_id \
         WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND al.workspace_id = $1 \
         AND lower(al.path) = lower($3) \
         ORDER BY (ar.audience = 'private') DESC, al.created_at DESC LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(path)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// Trims each segment and drops empty ones and a `.md` suffix:
/// `" Payments//Ledger/Runbook.md "` → `"Payments/Ledger/Runbook"`.
pub fn normalize_path(p: &str) -> String {
    let p = p.replace('\\', "/");
    let p = p.trim();
    let p = p.strip_suffix(".md").unwrap_or(p);
    p.split('/')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// A note path's last segment.
pub fn title_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, last)| last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_hrefs() {
        assert_eq!(
            normalize_path("  Payments//Ledger /  Rollback   runbook.md "),
            "Payments/Ledger/Rollback runbook"
        );
        assert_eq!(title_of("a/b/Rollback runbook"), "Rollback runbook");
        assert_eq!(title_of("Top"), "Top");
        assert_eq!(
            note_href("agents/atlas/Partition gotchas"),
            "/wiki/agents/atlas/Partition%20gotchas"
        );
    }
}
