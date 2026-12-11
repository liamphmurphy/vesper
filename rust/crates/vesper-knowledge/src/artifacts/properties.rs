//! Port of `server/internal/artifacts/properties.go`.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Artifact, ArtifactVersion};

use super::MAX_MARKDOWN_BYTES;
use super::go_quote;
use super::service::valid_note_path;
use crate::links;

/// Native frontmatter values: text (including dates and `[[links]]`), numbers,
/// checkboxes and lists. `tags` and `aliases` are reserved string lists.
pub type Properties = serde_json::Map<String, Value>;

#[allow(clippy::expect_used)]
static TAG_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)`[^`\n]*`|!?\[\[[^\]\n]*\]\]|\[[^\]\n]*\]\([^\n)]*\)|<[^>\n]*>")
        .expect("tag code pattern")
});
#[allow(clippy::expect_used)]
static INLINE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\t\n\f\r (])#([\p{L}\p{N}_][\p{L}\p{N}_/-]*)").expect("inline tag pattern")
});
#[allow(clippy::expect_used)]
static TAG_FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").expect("tag fence pattern"));

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Decodes stored properties; anything that isn't an object is empty.
pub fn decode_properties(raw: &Value) -> Properties {
    match raw {
        Value::Object(m) => m.clone(),
        _ => Properties::new(),
    }
}

/// Reads a `tags`/`aliases`-style value: nothing, one string, or a list of
/// strings.
pub fn string_list(v: Option<&Value>) -> Result<Vec<String>, AppError> {
    match v {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => Ok(s.clone()),
                _ => Err(AppError::invalid(
                    "properties",
                    "lists must contain strings",
                )),
            })
            .collect(),
        Some(_) => Err(AppError::invalid(
            "properties",
            "tags and aliases must be string lists",
        )),
    }
}

/// Export envelope fields, not custom properties.
pub fn reserved_property(k: &str) -> bool {
    matches!(
        k,
        "vesper_id" | "lazyagents_id" | "created" | "updated" | "project" | "title" | "audience"
    )
}

/// Validates and canonicalizes properties for storage.
pub fn normalize_properties(p: &Properties) -> Result<Value, AppError> {
    let mut out = Properties::new();
    for (k, v) in p {
        if reserved_property(k) {
            return Err(AppError::invalid(
                "properties",
                format!("{k} is reserved frontmatter"),
            ));
        }
        if k.trim().is_empty() {
            return Err(AppError::invalid("properties", "keys must not be empty"));
        }
        if k == "tags" || k == "aliases" {
            let mut vals: Vec<String> = Vec::new();
            for s in string_list(Some(v))? {
                let s = if k == "tags" {
                    let t = s.trim();
                    t.strip_prefix('#').unwrap_or(t).to_lowercase()
                } else {
                    valid_note_path(&s).map_err(|e| {
                        AppError::invalid("aliases", format!("must be link-safe names: {e}"))
                    })?
                };
                if !s.is_empty() && !vals.contains(&s) {
                    vals.push(s);
                }
            }
            out.insert(k.clone(), Value::from(vals));
            continue;
        }
        match v {
            Value::String(_) | Value::Bool(_) | Value::Number(_) => {
                out.insert(k.clone(), v.clone());
            }
            Value::Array(_) => {
                out.insert(k.clone(), Value::from(string_list(Some(v))?));
            }
            _ => {
                return Err(AppError::invalid(
                    "properties",
                    format!("{k} must be text, number, date, checkbox, list or link"),
                ));
            }
        }
    }
    let out = Value::Object(out);
    let len = serde_json::to_string(&out)
        .map_err(|e| AppError::invalid("properties", e.to_string()))?
        .len();
    if len > MAX_MARKDOWN_BYTES {
        return Err(AppError::invalid("properties", "must be at most 2 MB"));
    }
    Ok(out)
}

/// Blanks fenced and indented code, keeping line numbers.
fn outside_fences(body: &str) -> String {
    let mut lines: Vec<&str> = body.split('\n').collect();
    let mut marker = "";
    for line in lines.iter_mut() {
        let m = TAG_FENCE.captures(line);
        if !marker.is_empty() {
            if let Some(m) = &m {
                let fence = m.get(1).map_or("", |g| g.as_str());
                let rest = m.get(2).map_or("", |g| g.as_str());
                if fence.as_bytes()[0] == marker.as_bytes()[0]
                    && fence.len() >= marker.len()
                    && rest.trim().is_empty()
                {
                    marker = "";
                }
            }
            *line = "";
            continue;
        }
        if let Some(m) = &m {
            marker = m.get(1).map_or("", |g| g.as_str());
            // `marker` borrows `line`'s text, which stays valid for the loop.
            *line = "";
            continue;
        }
        if line.starts_with("    ") || line.starts_with('\t') {
            *line = "";
        }
    }
    lines.join("\n")
}

/// All of a page's tags: the `tags` property and inline `#tags` outside code,
/// lower-cased, de-duplicated and sorted.
pub fn tags(p: &Properties, body: &str) -> Vec<String> {
    let mut all: Vec<String> = string_list(p.get("tags")).unwrap_or_default();
    let blanked = TAG_CODE
        .replace_all(&outside_fences(body), " ")
        .into_owned();
    for m in INLINE_TAG.captures_iter(&blanked) {
        if let Some(g) = m.get(1) {
            all.push(g.as_str().to_owned());
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for t in all {
        let t = t.trim();
        let t = t.strip_prefix('#').unwrap_or(t).to_lowercase();
        if !t.is_empty() && seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out.sort();
    out
}

/// `LockNotePaths`: serializes note path allocation in a workspace.
pub async fn lock_note_paths(conn: &mut PgConnection, ws: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('note-paths:' || $1::uuid::text, 0))",
    )
    .bind(ws)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Runs only on publication, in the same locked transaction as the body. It
/// never exposes properties on a pending suggestion.
pub async fn index_properties(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
) -> Result<(), AppError> {
    if a.r#type != "note" {
        return Ok(());
    }
    lock_note_paths(conn, a.workspace_id).await?;
    let p = decode_properties(&v.properties);
    sqlx::query("DELETE FROM artifact_aliases WHERE artifact_id = $1 AND kind = 'alias'")
        .bind(a.id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    let viewer = pageview::from().user_id;
    for name in string_list(p.get("aliases")).unwrap_or_default() {
        if let Some(other) =
            links::get_note_by_path(&mut *conn, a.workspace_id, &name, viewer).await?
            && other.id != a.id
        {
            return Err(AppError::invalid(
                "aliases",
                format!("{} is another page's path", go_quote(&name)),
            ));
        }
        if let Some(other) =
            links::find_note_by_alias(&mut *conn, a.workspace_id, &name, viewer).await?
            && other.id != a.id
        {
            return Err(AppError::invalid(
                "aliases",
                format!("{} belongs to another page", go_quote(&name)),
            ));
        }
        sqlx::query(
            "INSERT INTO artifact_aliases (workspace_id, artifact_id, path, kind) VALUES ($1, $2, $3, 'alias') \
             ON CONFLICT (artifact_id, path) DO NOTHING",
        )
        .bind(a.workspace_id)
        .bind(a.id)
        .bind(&name)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    sqlx::query("DELETE FROM page_tags WHERE artifact_id = $1")
        .bind(a.id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    let body = v.body_md.as_deref().unwrap_or("");
    sqlx::query(
        "INSERT INTO page_tags (artifact_id, tag) SELECT $1::uuid, unnest($2::text[]) ON CONFLICT DO NOTHING",
    )
    .bind(a.id)
    .bind(tags(&p, body))
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// ADR §3.3: free display text, 1–200 characters.
pub fn valid_page_title(title: &str) -> Result<String, AppError> {
    let title = title.trim();
    let n = title.chars().count();
    if !(1..=200).contains(&n) {
        return Err(AppError::invalid("title", "must be 1–200 characters"));
    }
    Ok(title.to_owned())
}

/// Serializes allocation so concurrent duplicate titles get deterministic
/// numeric suffixes, without displacing old moved paths.
pub async fn derived_note_path(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
) -> Result<String, AppError> {
    derived_note_path_in(conn, ws, title, "", Uuid::nil()).await
}

async fn derived_note_path_in(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
    folder: &str,
    owner: Uuid,
) -> Result<String, AppError> {
    let title = valid_page_title(title)?;
    lock_note_paths(conn, ws).await?;
    let base = note_segment(&title);
    let budget = 300 - folder.chars().count() as i64;
    let viewer = pageview::from().user_id;
    let mut n = 1;
    loop {
        let suffix = if n > 1 {
            format!(" {n}")
        } else {
            String::new()
        };
        let limit = budget - suffix.chars().count() as i64;
        if limit < 1 {
            return Err(AppError::invalid(
                "path",
                "folder leaves no room for a unique page name",
            ));
        }
        let segment: String = base.chars().take(limit as usize).collect();
        let p = valid_note_path(&format!("{folder}{}{suffix}", segment.trim()))?;
        n += 1;
        if let Some(a) = links::get_note_by_path(&mut *conn, ws, &p, viewer).await?
            && a.id != owner
        {
            continue;
        }
        if let Some(a) = links::find_note_by_alias(&mut *conn, ws, &p, viewer).await?
            && a.id != owner
        {
            continue;
        }
        return Ok(p);
    }
}

/// Changes the title and last path segment together. The caller holds the
/// namespace lock before locking the page, as on a folder move.
pub async fn rename_note_title_tx(
    conn: &mut PgConnection,
    a: Artifact,
    title: &str,
) -> Result<Artifact, AppError> {
    let title = valid_page_title(title)?;
    if title == a.title {
        return Ok(a);
    }
    let Some(old_path) = a.path.clone() else {
        return Err(AppError::internal("artifacts: note has no path"));
    };
    let folder = old_path
        .rfind('/')
        .map_or(String::new(), |i| old_path[..=i].to_owned());
    let p = derived_note_path_in(conn, a.workspace_id, &title, &folder, a.id).await?;
    if old_path.to_lowercase() != p.to_lowercase() {
        sqlx::query(
            "INSERT INTO artifact_aliases (workspace_id, artifact_id, path) VALUES ($1, $2, $3) \
             ON CONFLICT (artifact_id, path) DO UPDATE SET artifact_id = EXCLUDED.artifact_id, kind = 'moved', created_at = now()",
        )
        .bind(a.workspace_id)
        .bind(a.id)
        .bind(&old_path)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    // Allocation permits only this page's aliases; another page's are skipped.
    sqlx::query(
        "DELETE FROM artifact_aliases WHERE workspace_id = $1 AND artifact_id=$2 AND lower(path) = lower($3) AND kind='moved'",
    )
    .bind(a.workspace_id)
    .bind(a.id)
    .bind(&p)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    let sql = format!(
        "UPDATE artifacts SET path = $2, title = $3, audience = CASE WHEN lower($2::text) LIKE 'agents/%' OR lower($2::text) LIKE 'patterns/proposed/%' THEN 'agent' WHEN audience = 'agent' THEN 'shared' ELSE audience END WHERE id = $1 RETURNING {}",
        crate::links::resolve::ARTIFACT_COLUMNS
    );
    let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(a.id)
        .bind(&p)
        .bind(&title)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    links::resolve_pending(conn, a.workspace_id).await?;
    Ok(a)
}

/// Derives the link-safe part of a free display title.
pub fn note_segment(title: &str) -> String {
    let mapped: String = title
        .chars()
        .map(|r| {
            if "[]#|^/\\".contains(r) || (r as u32) < 32 {
                ' '
            } else {
                r
            }
        })
        .collect();
    let mut base = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    // Normalize suffixes before checking collisions; valid_note_path strips .md.
    while let Some(rest) = base.strip_suffix(".md") {
        base = rest.to_owned();
    }
    let base = base.trim();
    if base.is_empty() || base == "." || base == ".." {
        return "Untitled".to_owned();
    }
    base.to_owned()
}

/// Like [`derived_note_path`], inside `folder`.
pub async fn derived_note_path_in_folder(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
    folder: &str,
) -> Result<String, AppError> {
    let mut folder = folder.trim_matches('/').to_owned();
    if !folder.is_empty() {
        valid_note_path(&format!("{folder}/placeholder"))?;
        folder.push('/');
    }
    derived_note_path_in(conn, ws, title, &folder, Uuid::nil()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_tags_outside_code() {
        let body = "# Heading\n\n#Work/nested (#other) #work/nested `#inlinecode`\n\n    #indent\n\t#tab\n\n````md\n#fence\n```\n#stillfence\n````\n#after\n~~~\n#unclosed";
        let mut p = Properties::new();
        p.insert("tags".into(), serde_json::json!(["Explicit"]));
        assert_eq!(
            tags(&p, body),
            vec!["after", "explicit", "other", "work/nested"]
        );
    }

    #[test]
    fn normalize_properties_rules() {
        let obj = |v: Value| match v {
            Value::Object(m) => m,
            _ => Properties::new(),
        };
        let ok = normalize_properties(&obj(serde_json::json!({
            "tags": ["#A", "a", " b "], "aliases": ["Old/Name.md"], "n": 3, "flag": true,
            "list": ["x"], "t": "text",
        })))
        .expect("valid");
        assert_eq!(ok["tags"], serde_json::json!(["a", "b"]));
        assert_eq!(ok["aliases"], serde_json::json!(["Old/Name"]));
        assert_eq!(ok["list"], serde_json::json!(["x"]));
        for bad in [
            serde_json::json!({"title": "x"}),
            serde_json::json!({" ": "x"}),
            serde_json::json!({"k": null}),
            serde_json::json!({"k": {"a": 1}}),
            serde_json::json!({"k": [1]}),
            serde_json::json!({"tags": 5}),
            serde_json::json!({"aliases": ["a|b"]}),
        ] {
            assert!(
                matches!(
                    normalize_properties(&obj(bad.clone())),
                    Err(AppError::Invalid { .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn note_segments_and_titles() {
        assert_eq!(note_segment("A/B [x]#y|z^w.md.md"), "A B x y z w");
        assert_eq!(note_segment("  .. "), "Untitled");
        assert_eq!(note_segment("***"), "***");
        assert!(valid_page_title("  ").is_err());
        assert_eq!(valid_page_title(" T ").as_deref().ok(), Some("T"));
        assert!(valid_page_title(&"x".repeat(201)).is_err());
    }
}
