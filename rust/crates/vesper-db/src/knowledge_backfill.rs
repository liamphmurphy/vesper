//! Post-migration Knowledge backfills ported from `server/internal/db/knowledge.go`:
//!
//! - [`backfill_knowledge`]: resumable backfill for unindexed `doc_page_redirects`
//!   rows that populates outlines, properties/tags/aliases, search text,
//!   summaries, wikilinks, review hunks, and original canvas timestamps.
//! - [`backfill_rule_summaries`]: recomputes stored summaries of note artifacts
//!   that still open with a horizontal rule (`---`, `***`, `___`) from before
//!   `summary()` learned to skip frontmatter and thematic breaks.
//!
//! Kept self-contained inside `vesper-db` (Layer 1) so `vesper-db` never
//! depends on `vesper-knowledge` (which depends on `vesper-db`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::models::{Artifact, ArtifactVersion};
use crate::{Error, Result};

const ARTIFACT_COLUMNS: &str = "id, workspace_id, type, title, number, summary, author_type, \
    author_id, current_version_id, search_text, search, created_at, updated_at, path, audience, \
    owner_user_id, persona_direct, persona_paused, chat_session_id, canvas_id, sheet_workbook_id";

const ARTIFACT_VERSION_COLUMNS: &str = "v.id, v.artifact_id, v.seq, v.label, v.body_md, \
    v.blob_key, v.filename, v.content_type, v.size_bytes, v.note, v.created_by_type, \
    v.created_by_id, v.created_at, v.state, v.based_on_version_id, v.decided_by_id, \
    v.decided_at, v.review_state, v.reviewed_by_user_id, v.reviewed_at, v.review_note, \
    v.review_pins, v.properties, v.changes, v.source_canvas_version_id, \
    v.review_snapshot_key, v.review_snapshot_renderer, v.review_snapshot_sha256, v.word_count";

const SOURCE_ARTIFACT: &str = "artifact";
const KIND_ARTIFACT: &str = "artifact";
const KIND_SECTION: &str = "section";
const KIND_AGENT: &str = "agent";
const KIND_UNRESOLVED: &str = "unresolved";
const SNIPPET_MAX: usize = 200;

#[allow(clippy::expect_used)]
static ATX_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$").expect("atx heading regex")
});
#[allow(clippy::expect_used)]
static INLINE_MD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*`~]|\[([^\]]*)\]\([^)]*\)").expect("inline markdown regex"));
#[allow(clippy::expect_used)]
static WIKILINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(!?)\[\[([^\[\]\n]+?)\]\]").expect("wikilink regex"));
#[allow(clippy::expect_used)]
static CODE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`+[^`\n]*`+").expect("code span regex"));
#[allow(clippy::expect_used)]
static LIST_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\f\r ]*(?:[-*+]|[0-9]+[.)]|>|#{1,6})[\t\n\f\r ]+")
        .expect("list marker regex")
});
#[allow(clippy::expect_used)]
static EMPHASIS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\*{1,3}|~~").expect("emphasis regex"));
#[allow(clippy::expect_used)]
static WORD_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{Nd}]+").expect("word run regex"));
#[allow(clippy::expect_used)]
static ADR_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^ADR-([0-9]+)$").expect("adr id regex"));
#[allow(clippy::expect_used)]
static TAG_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)`[^`\n]*`|!?\[\[[^\]\n]*\]\]|\[[^\]\n]*\]\([^\n)]*\)|<[^>\n]*>")
        .expect("tag code regex")
});
#[allow(clippy::expect_used)]
static INLINE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\t\n\f\r (])#([\p{L}\p{N}_][\p{L}\p{N}_/-]*)").expect("inline tag regex")
});
#[allow(clippy::expect_used)]
static TAG_FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").expect("tag fence regex"));

#[derive(Debug, sqlx::FromRow)]
struct UnindexedDocPage {
    id: Uuid,
    workspace_id: Uuid,
    chat_session_id: Option<Uuid>,
}

#[derive(Debug, sqlx::FromRow)]
struct VersionSummary {
    id: Uuid,
    seq: i32,
}

/// Resumable post-migration backfill that populates outlines, properties,
/// tags, aliases, search text, summaries, wikilinks, and review hunks for
/// migrated `doc_page_redirects` rows (port of Go's `backfillKnowledge`).
pub async fn backfill_knowledge(pool: &PgPool) -> Result<()> {
    let pages = sqlx::query_as::<_, UnindexedDocPage>(
        "SELECT a.id, a.workspace_id, a.chat_session_id
         FROM doc_page_redirects d
         JOIN artifacts a ON a.id = d.artifact_id
         WHERE NOT d.indexed",
    )
    .fetch_all(pool)
    .await?;

    for page in pages {
        let mut tx = pool.begin().await?;

        let viewer: Option<Uuid> = if let Some(chat_id) = page.chat_session_id {
            let created_by: Uuid = sqlx::query_scalar(
                "SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2",
            )
            .bind(chat_id)
            .bind(page.workspace_id)
            .fetch_one(&mut *tx)
            .await?;
            Some(created_by)
        } else {
            None
        };

        lock_note_paths(&mut tx, page.workspace_id).await?;

        let lock_sql = format!(
            "SELECT {ARTIFACT_COLUMNS} FROM artifacts
             WHERE id = $1 AND workspace_id = $2
               AND artifact_visible(audience, owner_user_id, $3::uuid)
             FOR UPDATE"
        );
        let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(lock_sql))
            .bind(page.id)
            .bind(page.workspace_id)
            .bind(viewer)
            .fetch_one(&mut *tx)
            .await?;

        let versions = sqlx::query_as::<_, VersionSummary>(
            "SELECT id, seq FROM artifact_versions
             WHERE artifact_id = $1
               AND EXISTS (
                   SELECT 1 FROM artifacts a
                   WHERE a.id = artifact_id
                     AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
               )
               AND state = 'published'
               AND label <> 'suggestion'
             ORDER BY seq DESC",
        )
        .bind(a.id)
        .bind(viewer)
        .fetch_all(&mut *tx)
        .await?;

        for ver in &versions {
            let v = get_artifact_version(&mut tx, ver.id, a.id, a.workspace_id, viewer).await?;
            let (Some(_), Some(body_md)) = (v.source_canvas_version_id, v.body_md.as_deref())
            else {
                continue;
            };
            let has_sections: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM artifact_sections s
                    WHERE EXISTS (
                        SELECT 1 FROM artifact_versions v
                        JOIN artifacts a ON a.id = v.artifact_id
                        WHERE v.id = s.version_id
                          AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
                    )
                    AND s.version_id = $1
                )",
            )
            .bind(v.id)
            .bind(viewer)
            .fetch_one(&mut *tx)
            .await?;
            if !has_sections {
                for (i, sec) in outline(body_md).into_iter().enumerate() {
                    sqlx::query(
                        "INSERT INTO artifact_sections (version_id, position, level, anchor, heading)
                         VALUES ($1, $2, $3, $4, $5)",
                    )
                    .bind(v.id)
                    .bind((i + 1) as i32)
                    .bind(sec.level)
                    .bind(&sec.anchor)
                    .bind(&sec.heading)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }

        if let Some(current_version_id) = a.current_version_id {
            let v = get_artifact_version(&mut tx, current_version_id, a.id, a.workspace_id, viewer)
                .await?;
            publish(&mut tx, &a, &v, viewer).await?;
        }

        let reviews_sql = format!(
            "SELECT {ARTIFACT_VERSION_COLUMNS}
             FROM artifact_versions v
             JOIN artifacts a ON a.id = v.artifact_id
             WHERE a.id = $1 AND a.workspace_id = $2
               AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
               AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending'))
             ORDER BY v.seq"
        );
        let reviews = sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(reviews_sql))
            .bind(a.id)
            .bind(a.workspace_id)
            .bind(viewer)
            .fetch_all(&mut *tx)
            .await?;

        for v in reviews {
            let is_empty_changes = v.changes.as_array().is_some_and(Vec::is_empty);
            let Some(body_md) = v.body_md.as_deref() else {
                continue;
            };
            if !is_empty_changes {
                continue;
            }
            let mut before = String::new();
            let mut props = Properties::new();
            for ver in &versions {
                if ver.seq >= v.seq {
                    continue;
                }
                let prev =
                    get_artifact_version(&mut tx, ver.id, a.id, a.workspace_id, viewer).await?;
                if let Some(prev_body) = prev.body_md {
                    before = prev_body;
                }
                props = decode_properties(&prev.properties);
                break;
            }
            if v.state == "suggested"
                && let Some(cur_id) = a.current_version_id
            {
                let head =
                    get_artifact_version(&mut tx, cur_id, a.id, a.workspace_id, viewer).await?;
                if let Some(head_body) = head.body_md {
                    before = head_body;
                }
                props = decode_properties(&head.properties);
            }
            let computed = page_changes(
                &before,
                body_md,
                &props,
                &decode_properties(&v.properties),
                &v.note,
            );
            let changes_val = serde_json::to_value(&computed)
                .map_err(|e| Error::Migrate(format!("marshal page changes: {e}")))?;
            sqlx::query(
                "UPDATE artifact_versions v
                 SET changes = $4, review_state = $5
                 FROM artifacts a
                 WHERE v.id = $1 AND a.id = v.artifact_id
                   AND a.workspace_id = $2
                   AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)",
            )
            .bind(v.id)
            .bind(a.workspace_id)
            .bind(viewer)
            .bind(changes_val)
            .bind(Some("pending"))
            .execute(&mut *tx)
            .await?;
        }

        resolve_pending_links(&mut tx, a.workspace_id, viewer).await?;

        sqlx::query(
            "UPDATE artifacts a
             SET created_at = c.created_at, updated_at = c.updated_at
             FROM doc_page_redirects d
             JOIN chat_canvases c ON c.id = d.canvas_id
             WHERE a.id = d.artifact_id AND a.id = $1 AND NOT d.merged
               AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)",
        )
        .bind(a.id)
        .bind(viewer)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE doc_page_redirects SET indexed = true WHERE artifact_id = $1")
            .bind(a.id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
    }

    Ok(())
}

/// Recomputes the stored summary of note pages saved before `summary()`
/// learned to skip horizontal rules and frontmatter, which left `"---"` as the
/// preview. Selects only summaries opening with a rule so after the first run
/// it finds nothing to write (port of Go's `backfillRuleSummaries`).
pub async fn backfill_rule_summaries(pool: &PgPool) -> Result<()> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT a.id, a.summary, v.body_md
         FROM artifacts a
         JOIN artifact_versions v ON v.id = a.current_version_id
         WHERE a.type = 'note'
           AND v.body_md IS NOT NULL
           AND a.summary ~ '^(---|[*]{3}|___)'",
    )
    .fetch_all(pool)
    .await?;

    let mut fixes: Vec<(Uuid, String)> = Vec::new();
    for (id, old, body) in rows {
        let next = summary(&body);
        if next != old {
            fixes.push((id, next));
        }
    }

    for (id, next_summary) in fixes {
        // `artifacts_touch` sets `updated_at` to `now()` unless the update
        // changes it, which would float every fixed page to the top of Recent.
        // A microsecond nudge keeps the page's place.
        sqlx::query(
            "UPDATE artifacts
             SET summary = $2, updated_at = updated_at + interval '1 microsecond'
             WHERE id = $1",
        )
        .bind(id)
        .bind(&next_summary)
        .execute(pool)
        .await?;
    }

    Ok(())
}

async fn lock_note_paths(conn: &mut PgConnection, ws: Uuid) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('note-paths:' || $1::uuid::text, 0))",
    )
    .bind(ws)
    .execute(conn)
    .await?;
    Ok(())
}

async fn get_artifact_version(
    conn: &mut PgConnection,
    version_id: Uuid,
    artifact_id: Uuid,
    workspace_id: Uuid,
    viewer: Option<Uuid>,
) -> Result<ArtifactVersion> {
    let sql = format!(
        "SELECT {ARTIFACT_VERSION_COLUMNS}
         FROM artifact_versions v
         JOIN artifacts a ON a.id = v.artifact_id
         WHERE artifact_visible(a.audience, a.owner_user_id, $4::uuid)
           AND v.id = $1 AND v.artifact_id = $2 AND a.workspace_id = $3"
    );
    let row = sqlx::query_as::<_, ArtifactVersion>(sqlx::AssertSqlSafe(sql))
        .bind(version_id)
        .bind(artifact_id)
        .bind(workspace_id)
        .bind(viewer)
        .fetch_one(conn)
        .await?;
    Ok(row)
}

async fn publish(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
    viewer: Option<Uuid>,
) -> Result<()> {
    index_properties(conn, a, v, viewer).await?;
    let mut summary_text = a.summary.clone();
    let mockup = a.r#type == "mockup";
    let search = if let Some(body) = v.body_md.as_deref() {
        let mut s = plain_text(body);
        if a.r#type == "note" {
            s.push('\n');
            s.push_str(&extract_tags(&decode_properties(&v.properties), body).join(" "));
        }
        if summary_text.is_empty() || a.r#type == "note" {
            summary_text = summary(body);
        }
        s
    } else if let Some(f) = v.filename.as_deref() {
        f.to_owned()
    } else {
        String::new()
    };

    sqlx::query(
        "UPDATE artifacts SET current_version_id = $2, search_text = $3, summary = $4 WHERE id = $1",
    )
    .bind(a.id)
    .bind(v.id)
    .bind(&search)
    .bind(&summary_text)
    .execute(&mut *conn)
    .await?;

    let body = match (v.body_md.as_deref(), mockup) {
        (Some(b), false) => b,
        _ => "",
    };
    index_links(conn, a.workspace_id, a.id, Some(v.id), body, viewer).await?;
    if a.r#type == "note" {
        resolve_pending_links(conn, a.workspace_id, viewer).await?;
    }
    Ok(())
}

async fn index_properties(
    conn: &mut PgConnection,
    a: &Artifact,
    v: &ArtifactVersion,
    viewer: Option<Uuid>,
) -> Result<()> {
    if a.r#type != "note" {
        return Ok(());
    }
    lock_note_paths(conn, a.workspace_id).await?;
    let p = decode_properties(&v.properties);

    sqlx::query("DELETE FROM artifact_aliases WHERE artifact_id = $1 AND kind = 'alias'")
        .bind(a.id)
        .execute(&mut *conn)
        .await?;

    for name in string_list(p.get("aliases")) {
        if let Some(other_id) =
            get_note_id_by_path(&mut *conn, a.workspace_id, &name, viewer).await?
            && other_id != a.id
        {
            return Err(Error::Migrate(format!(
                "alias {:?} is another page's path",
                name
            )));
        }
        if let Some(other_id) =
            find_note_id_by_alias(&mut *conn, a.workspace_id, &name, viewer).await?
            && other_id != a.id
        {
            return Err(Error::Migrate(format!(
                "alias {:?} belongs to another page",
                name
            )));
        }
        sqlx::query(
            "INSERT INTO artifact_aliases (workspace_id, artifact_id, path, kind)
             VALUES ($1, $2, $3, 'alias')
             ON CONFLICT (artifact_id, path) DO NOTHING",
        )
        .bind(a.workspace_id)
        .bind(a.id)
        .bind(&name)
        .execute(&mut *conn)
        .await?;
    }

    sqlx::query("DELETE FROM page_tags WHERE artifact_id = $1")
        .bind(a.id)
        .execute(&mut *conn)
        .await?;
    let body = v.body_md.as_deref().unwrap_or("");
    let page_tags = extract_tags(&p, body);
    sqlx::query(
        "INSERT INTO page_tags (artifact_id, tag)
         SELECT $1::uuid, unnest($2::text[])
         ON CONFLICT DO NOTHING",
    )
    .bind(a.id)
    .bind(&page_tags)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

async fn index_links(
    conn: &mut PgConnection,
    ws: Uuid,
    source_id: Uuid,
    version_id: Option<Uuid>,
    md: &str,
    viewer: Option<Uuid>,
) -> Result<()> {
    sqlx::query("DELETE FROM knowledge_links WHERE source_kind = $1 AND source_id = $2")
        .bind(SOURCE_ARTIFACT)
        .bind(source_id)
        .execute(&mut *conn)
        .await?;

    for (i, r) in parse_wikilinks(md).iter().enumerate() {
        if r.target.is_empty() {
            continue;
        }
        let t = resolve_link(&mut *conn, ws, &r.target, &r.anchor, viewer).await?;
        let mut anchor = t.anchor.clone();
        if t.kind == KIND_UNRESOLVED && !r.anchor.is_empty() {
            anchor = if r.anchor.starts_with('^') {
                r.anchor.clone()
            } else {
                slug(&r.anchor)
            };
        }
        sqlx::query(
            "INSERT INTO knowledge_links
                (workspace_id, source_kind, source_id, source_version_id,
                 target_kind, target_id, target_anchor, target_text, raw_text, snippet, position)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(ws)
        .bind(SOURCE_ARTIFACT)
        .bind(source_id)
        .bind(version_id)
        .bind(t.kind)
        .bind(t.id)
        .bind(&anchor)
        .bind(&r.target)
        .bind(&r.raw)
        .bind(&r.snippet)
        .bind(i as i32)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn resolve_pending_links(
    conn: &mut PgConnection,
    ws: Uuid,
    viewer: Option<Uuid>,
) -> Result<()> {
    let texts: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT target_text FROM knowledge_links
         WHERE workspace_id = $1 AND target_kind = 'unresolved'",
    )
    .bind(ws)
    .fetch_all(&mut *conn)
    .await?;

    for text in texts {
        let t = resolve_link(&mut *conn, ws, &text, "", viewer).await?;
        if t.kind == KIND_UNRESOLVED {
            continue;
        }
        sqlx::query(
            "UPDATE knowledge_links SET
                target_kind = CASE WHEN target_anchor <> '' AND $2::text = 'artifact' THEN 'section' ELSE $2::text END,
                target_id = $3
             WHERE knowledge_links.workspace_id = $1
               AND knowledge_links.target_kind = 'unresolved'
               AND lower(knowledge_links.target_text) = lower($4)
               AND ($2::text NOT IN ('artifact', 'section') OR EXISTS (
                   SELECT 1 FROM artifacts dst WHERE dst.id = $3
                     AND (dst.audience <> 'private' OR EXISTS (
                         SELECT 1 FROM artifacts src
                         WHERE knowledge_links.source_kind = 'artifact'
                           AND src.id = knowledge_links.source_id
                           AND src.owner_user_id = dst.owner_user_id
                     ))
               ))",
        )
        .bind(ws)
        .bind(t.kind)
        .bind(t.id)
        .bind(&text)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

struct ResolvedTarget {
    kind: &'static str,
    id: Option<Uuid>,
    anchor: String,
}

async fn resolve_link(
    conn: &mut PgConnection,
    ws: Uuid,
    target: &str,
    anchor: &str,
    viewer: Option<Uuid>,
) -> Result<ResolvedTarget> {
    let target = trim_kind_prefix(target.trim());
    let anchor = anchor.trim();
    let sl = if anchor.is_empty() {
        String::new()
    } else if anchor.starts_with('^') {
        anchor.to_owned()
    } else {
        slug(anchor)
    };
    let ghost = ResolvedTarget {
        kind: KIND_UNRESOLVED,
        id: None,
        anchor: String::new(),
    };
    if target.is_empty() {
        return Ok(ghost);
    }

    if let Some(handle) = target.strip_prefix('@') {
        let agent_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM agents WHERE workspace_id = $1 AND handle = $2 AND archived_at IS NULL",
        )
        .bind(ws)
        .bind(handle.to_lowercase())
        .fetch_optional(&mut *conn)
        .await?;
        return Ok(match agent_id {
            Some(id) => ResolvedTarget {
                kind: KIND_AGENT,
                id: Some(id),
                anchor: String::new(),
            },
            None => ghost,
        });
    }

    if let Some(caps) = ADR_ID.captures(target) {
        let n = caps[1].parse::<i64>().unwrap_or(i64::MAX) as i32;
        let id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM artifacts
             WHERE artifact_visible(audience, owner_user_id, $3::uuid)
               AND workspace_id = $1 AND type = 'adr' AND number = $2",
        )
        .bind(ws)
        .bind(n)
        .bind(viewer)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(id) = id {
            return Ok(artifact_resolved(id, sl));
        }
    }

    let path = normalize_path(target);
    let note_by_path: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, current_version_id FROM artifacts
         WHERE artifact_visible(audience, owner_user_id, $2::uuid)
           AND workspace_id = $1 AND type = 'note' AND lower(path) = lower($3)
         ORDER BY (audience = 'private') DESC LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(&path)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((id, Some(_))) = note_by_path {
        return Ok(artifact_resolved(id, sl));
    }

    let note_by_title: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM artifacts
         WHERE artifact_visible(audience, owner_user_id, $2::uuid)
           AND workspace_id = $1 AND type = 'note' AND lower(title) = lower($3)
           AND current_version_id IS NOT NULL
         ORDER BY (audience = 'private') DESC, length(path), path
         LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(target)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = note_by_title {
        return Ok(artifact_resolved(id, sl));
    }

    let other_by_title: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM artifacts
         WHERE artifact_visible(audience, owner_user_id, $2::uuid)
           AND workspace_id = $1 AND type <> 'note' AND lower(title) = lower($3)
         ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(target)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = other_by_title {
        return Ok(artifact_resolved(id, sl));
    }

    if let Some(id) = find_note_id_by_alias(&mut *conn, ws, &path, viewer).await? {
        return Ok(artifact_resolved(id, sl));
    }

    Ok(ghost)
}

fn artifact_resolved(id: Uuid, anchor: String) -> ResolvedTarget {
    if anchor.is_empty() {
        ResolvedTarget {
            kind: KIND_ARTIFACT,
            id: Some(id),
            anchor,
        }
    } else {
        ResolvedTarget {
            kind: KIND_SECTION,
            id: Some(id),
            anchor,
        }
    }
}

async fn get_note_id_by_path(
    conn: &mut PgConnection,
    ws: Uuid,
    path: &str,
    viewer: Option<Uuid>,
) -> Result<Option<Uuid>> {
    let id = sqlx::query_scalar(
        "SELECT id FROM artifacts
         WHERE artifact_visible(audience, owner_user_id, $2::uuid)
           AND workspace_id = $1 AND type = 'note' AND lower(path) = lower($3)
         ORDER BY (audience = 'private') DESC LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(path)
    .fetch_optional(conn)
    .await?;
    Ok(id)
}

async fn find_note_id_by_alias(
    conn: &mut PgConnection,
    ws: Uuid,
    path: &str,
    viewer: Option<Uuid>,
) -> Result<Option<Uuid>> {
    let id = sqlx::query_scalar(
        "SELECT ar.id
         FROM artifact_aliases al
         JOIN artifacts ar ON ar.id = al.artifact_id
         WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid)
           AND al.workspace_id = $1
           AND lower(al.path) = lower($3)
         ORDER BY (ar.audience = 'private') DESC, al.created_at DESC
         LIMIT 1",
    )
    .bind(ws)
    .bind(viewer)
    .bind(path)
    .fetch_optional(conn)
    .await?;
    Ok(id)
}

// ---------------------------------------------------------------------------
// Pure Markdown / diff / link helpers (mirrored from artifacts & links).
// ---------------------------------------------------------------------------

type Properties = serde_json::Map<String, Value>;

fn decode_properties(raw: &Value) -> Properties {
    match raw {
        Value::Object(m) => m.clone(),
        _ => Properties::new(),
    }
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn fence_marker(line: &str) -> &'static str {
    let mut line = line;
    for _ in 0..3 {
        match line.strip_prefix(' ') {
            Some(rest) => line = rest,
            None => break,
        }
    }
    if line.starts_with("```") {
        "```"
    } else if line.starts_with("~~~") {
        "~~~"
    } else {
        ""
    }
}

fn strip_inline(s: &str) -> String {
    INLINE_MD
        .replace_all(s, |c: &regex::Captures<'_>| {
            c.get(1).map_or("", |g| g.as_str()).to_owned()
        })
        .into_owned()
}

pub(crate) fn slug(s: &str) -> String {
    let lower: String = s
        .chars()
        .map(|c| {
            let mut it = c.to_lowercase();
            match (it.next(), it.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        })
        .collect();
    let words: Vec<&str> = WORD_RUN.find_iter(&lower).map(|m| m.as_str()).collect();
    if words.is_empty() {
        "section".to_owned()
    } else {
        words.join("-")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Section {
    pub(crate) level: i32,
    pub(crate) heading: String,
    pub(crate) anchor: String,
}

pub(crate) fn outline(md: &str) -> Vec<Section> {
    let mut out = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut in_fence = "";
    for line in md.split('\n') {
        let line = line.trim_end_matches('\r');
        let f = fence_marker(line);
        if !f.is_empty() {
            if in_fence.is_empty() {
                in_fence = f;
            } else if in_fence == f {
                in_fence = "";
            }
            continue;
        }
        if !in_fence.is_empty() {
            continue;
        }
        let Some(m) = ATX_HEADING.captures(line) else {
            continue;
        };
        let level = m.get(1).map_or(0, |g| g.as_str().len());
        let text = strip_inline(m.get(2).map_or("", |g| g.as_str()))
            .trim()
            .to_owned();
        if text.is_empty() {
            continue;
        }
        let mut anchor = slug(&text);
        let n = seen.get(&anchor).copied().unwrap_or(0);
        if n > 0 {
            seen.insert(anchor.clone(), n + 1);
            anchor = format!("{anchor}-{}", n + 1);
        } else {
            seen.insert(anchor.clone(), 1);
        }
        out.push(Section {
            level: level as i32,
            heading: text,
            anchor,
        });
    }
    out
}

fn plain_text(md: &str) -> String {
    let mut b = String::new();
    for line in md.split('\n') {
        let line = line.trim_start_matches([' ', '\t', '>', '#', '-', '*', '+']);
        b.push_str(&strip_inline(line));
        b.push('\n');
    }
    b
}

fn is_rule(trimmed: &str) -> bool {
    let t: String = trimmed.chars().filter(|c| *c != ' ').collect();
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    t.chars().count() >= 3 && "-*_".contains(first) && chars.all(|c| c == first)
}

fn frontmatter_end(lines: &[&str]) -> usize {
    if lines.is_empty() || lines[0].trim() != "---" {
        return 0;
    }
    for (i, line) in lines[1..].iter().enumerate() {
        match line.trim() {
            "" => return 0,
            "---" => return i + 2,
            _ => {}
        }
    }
    0
}

/// First prose paragraph (skipping frontmatter, headings, lists, code fences,
/// tables, blockquotes, and thematic breaks), clipped to ~240 chars.
pub(crate) fn summary(md: &str) -> String {
    let mut para: Vec<&str> = Vec::new();
    let mut in_fence = false;
    let lines: Vec<&str> = md.split('\n').collect();
    for line in &lines[frontmatter_end(&lines)..] {
        let t = line.trim();
        if !fence_marker(line).is_empty() {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if t.is_empty() {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with('#')
            || t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with('|')
            || t.starts_with('>')
            || is_rule(t)
        {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(t);
    }
    let s = strip_inline(&para.join(" ")).trim().to_owned();
    if s.chars().count() > 240 {
        let mut cut: String = s.chars().take(240).collect();
        if let Some(i) = cut.rfind(' ')
            && i > 160
        {
            cut.truncate(i);
        }
        return format!("{cut}…");
    }
    s
}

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
            *line = "";
            continue;
        }
        if line.starts_with("    ") || line.starts_with('\t') {
            *line = "";
        }
    }
    lines.join("\n")
}

fn extract_tags(p: &Properties, body: &str) -> Vec<String> {
    let mut all = string_list(p.get("tags"));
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

#[derive(Debug, Default)]
struct LinkRef {
    raw: String,
    target: String,
    anchor: String,
    snippet: String,
}

fn lines_of(md: &str) -> impl Iterator<Item = &str> {
    let mut it = md.split('\n').peekable();
    std::iter::from_fn(move || {
        let line = it.next()?;
        if line.is_empty() && it.peek().is_none() {
            None
        } else {
            Some(line)
        }
    })
}

fn trim_kind_prefix(target: &str) -> &str {
    for kind in ["page:", "wiki:"] {
        let bytes = target.as_bytes();
        if bytes.len() > kind.len()
            && bytes[..kind.len()].eq_ignore_ascii_case(kind.as_bytes())
            && bytes[kind.len()] != b' '
        {
            return &target[kind.len()..];
        }
    }
    target
}

fn normalize_path(p: &str) -> String {
    let p = p.replace('\\', "/");
    let p = p.trim();
    let p = p.strip_suffix(".md").unwrap_or(p);
    p.split('/')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn link_snippet(line: &str, start: usize, end: usize) -> String {
    let (mut line, mut start, mut end) = (line, start, end);
    if let Some(m) = LIST_MARKER.find(line)
        && m.end() <= start
    {
        let off = m.end();
        line = &line[off..];
        start -= off;
        end -= off;
    }
    let clipped;
    if line.chars().count() > SNIPPET_MAX {
        let mid = (start + end) / 2;
        let mut from = mid.saturating_sub(SNIPPET_MAX / 2);
        let mut to = (from + SNIPPET_MAX).min(line.len());
        from = to.saturating_sub(SNIPPET_MAX);
        while from > 0 && !line.is_char_boundary(from) {
            from -= 1;
        }
        while to < line.len() && !line.is_char_boundary(to) {
            to += 1;
        }
        let prefix = if from > 0 { "…" } else { "" };
        let suffix = if to < line.len() { "…" } else { "" };
        clipped = format!("{prefix}{}{suffix}", line[from..to].trim());
        line = &clipped;
    }
    EMPHASIS.replace_all(line, "").trim().to_owned()
}

fn parse_wikilinks(md: &str) -> Vec<LinkRef> {
    let mut out = Vec::new();
    let mut in_fence = "";
    for line in lines_of(md) {
        let line = line.trim_end_matches('\r');
        let f = fence_marker(line);
        if !f.is_empty() {
            if in_fence.is_empty() {
                in_fence = f;
            } else if in_fence == f {
                in_fence = "";
            }
            continue;
        }
        if !in_fence.is_empty() || !line.contains("[[") {
            continue;
        }
        let scan = CODE_SPAN.replace_all(line, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
        for caps in WIKILINK.captures_iter(&scan) {
            let (Some(whole), Some(inner)) = (caps.get(0), caps.get(2)) else {
                continue;
            };
            let mut inner_str = line[inner.range()].replace("\\|", "|");
            if let Some((t, _)) = inner_str.split_once('|') {
                inner_str = t.to_owned();
            }
            let mut anchor = String::new();
            if let Some((t, a)) = inner_str.split_once('#') {
                anchor = a.trim().to_owned();
                inner_str = t.to_owned();
            }
            let target = trim_kind_prefix(inner_str.trim()).to_owned();
            if target.is_empty() && anchor.is_empty() {
                continue;
            }
            out.push(LinkRef {
                raw: line[whole.range()].to_owned(),
                target,
                anchor,
                snippet: link_snippet(line, whole.start(), whole.end()),
            });
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PageChange {
    pub(crate) index: i32,
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) key: String,
    pub(crate) before: String,
    pub(crate) after: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) suffix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) why: String,
    pub(crate) state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) reason: String,
}

fn split_after(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = s.split_inclusive('\n').collect();
    if s.is_empty() || s.ends_with('\n') {
        v.push("");
    }
    v
}

fn go_json(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_else(|_| "null".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

pub(crate) fn page_changes(
    before: &str,
    after: &str,
    old: &Properties,
    next: &Properties,
    why: &str,
) -> Vec<PageChange> {
    let mut out: Vec<PageChange> = Vec::new();
    let a = split_after(before);
    let b = split_after(after);
    if a.len() * b.len() > 1_000_000 {
        if before != after {
            out.push(PageChange {
                kind: "body".into(),
                before: before.into(),
                after: after.into(),
                ..PageChange::default()
            });
        }
    } else {
        let w = b.len() + 1;
        let mut dp = vec![0usize; (a.len() + 1) * w];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * w + j] = if a[i] == b[j] {
                    1 + dp[(i + 1) * w + j + 1]
                } else {
                    dp[(i + 1) * w + j].max(dp[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                i += 1;
                j += 1;
                continue;
            }
            let ai = i;
            let (mut removed, mut added) = (String::new(), String::new());
            while i < a.len() || j < b.len() {
                if i < a.len() && j < b.len() && a[i] == b[j] {
                    break;
                }
                if j < b.len() && (i == a.len() || dp[i * w + j + 1] >= dp[(i + 1) * w + j]) {
                    added.push_str(b[j]);
                    j += 1;
                } else {
                    removed.push_str(a[i]);
                    i += 1;
                }
            }
            out.push(PageChange {
                kind: "body".into(),
                before: removed,
                after: added,
                prefix: a[ai.saturating_sub(1)..ai].concat(),
                suffix: a[i..a.len().min(i + 1)].concat(),
                ..PageChange::default()
            });
        }
    }
    let keys: BTreeSet<&String> = old.keys().chain(next.keys()).collect();
    for k in keys {
        let (x, y) = (old.get(k), next.get(k));
        let xb = go_json(x.unwrap_or(&Value::Null));
        let yb = go_json(y.unwrap_or(&Value::Null));
        if x.is_some() == y.is_some() && xb == yb {
            continue;
        }
        out.push(PageChange {
            kind: "property".into(),
            key: k.clone(),
            before: if x.is_some() { xb } else { String::new() },
            after: if y.is_some() { yb } else { String::new() },
            ..PageChange::default()
        });
    }
    for (i, c) in out.iter_mut().enumerate() {
        c.index = i as i32;
        c.state = "pending".into();
        c.why = why.into();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_skips_frontmatter_and_horizontal_rules() {
        let md = "---\ntags: [infra]\n---\n\n# Title\n\n---\n\n***\n\nFirst real paragraph with **bold**.\n\nSecond paragraph.";
        assert_eq!(summary(md), "First real paragraph with bold.");

        let lone_rule = "---\n\nActual preview line.\n";
        assert_eq!(summary(lone_rule), "Actual preview line.");

        let spaced_rule = "* * *\n\nHello world\n";
        assert_eq!(summary(spaced_rule), "Hello world");
    }

    #[test]
    fn outline_and_page_changes_match_go() {
        let md = "# Top\n```md\n# ignored\n```\n## Sub\n## Sub\n";
        let secs = outline(md);
        assert_eq!(
            secs,
            vec![
                Section {
                    level: 1,
                    heading: "Top".into(),
                    anchor: "top".into(),
                },
                Section {
                    level: 2,
                    heading: "Sub".into(),
                    anchor: "sub".into(),
                },
                Section {
                    level: 2,
                    heading: "Sub".into(),
                    anchor: "sub-2".into(),
                },
            ]
        );

        let mut old_props = Properties::new();
        old_props.insert("status".into(), Value::String("draft".into()));
        let mut new_props = Properties::new();
        new_props.insert("status".into(), Value::String("final".into()));
        let changes = page_changes(
            "line 1\nline 2\n",
            "line 1\nline two\n",
            &old_props,
            &new_props,
            "polish",
        );
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].kind, "body");
        assert_eq!(changes[0].before, "line 2\n");
        assert_eq!(changes[0].after, "line two\n");
        assert_eq!(changes[0].why, "polish");
        assert_eq!(changes[0].state, "pending");
        assert_eq!(changes[1].kind, "property");
        assert_eq!(changes[1].key, "status");
        assert_eq!(changes[1].before, "\"draft\"");
        assert_eq!(changes[1].after, "\"final\"");
    }
}
