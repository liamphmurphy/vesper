//! Port of `server/internal/wiki/backlinks.go`: linked and unlinked mentions
//! of a page or agent, linking a mention, and resolving a typed reference.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::Utc;
use regex::Regex;
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::Artifact;
use vesper_search::{Kind, SearchRequest};

use super::notes::Save;
use super::queries::{db, find_notes_by_title, get_artifact};
use super::service::Service;
use crate::artifacts::{Actor, Content, NewVersion, display_id};
use crate::links::{self, KIND_ARTIFACT, KIND_SECTION, KIND_UNRESOLVED, Target};

/// Names something links can point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ref {
    /// `artifact` | `agent`.
    pub kind: String,
    pub id: Uuid,
}

/// One source that mentions a target, with where.
#[derive(Debug, Clone, Serialize)]
pub struct Mention {
    /// `artifact`.
    pub source_kind: String,
    pub source_id: Uuid,
    /// How to show and open the source.
    pub source: Target,
    pub snippets: Vec<String>,
    /// Sections of the target it cites.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct BacklinksRow {
    source_kind: String,
    source_id: Uuid,
    target_kind: String,
    target_anchor: String,
    snippet: String,
    source_type: Option<String>,
    source_title: Option<String>,
    source_path: Option<String>,
    source_number: Option<i32>,
}

/// An artifact with only the fields a link target shows filled in.
pub(crate) fn stub_artifact(
    id: Uuid,
    typ: &str,
    title: &str,
    path: Option<String>,
    number: Option<i32>,
) -> Artifact {
    Artifact {
        id,
        workspace_id: Uuid::nil(),
        r#type: typ.to_owned(),
        title: title.to_owned(),
        number,
        summary: String::new(),
        author_type: String::new(),
        author_id: Uuid::nil(),
        current_version_id: None,
        search_text: String::new(),
        search: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        path,
        audience: String::new(),
        owner_user_id: None,
        persona_direct: false,
        persona_paused: false,
        chat_session_id: None,
        canvas_id: None,
        sheet_workbook_id: None,
    }
}

/// The linked mentions of a target, one entry per source.
pub async fn backlinks(
    conn: &mut PgConnection,
    ws: Uuid,
    r: &Ref,
) -> Result<Vec<Mention>, AppError> {
    let rows = sqlx::query_as::<_, BacklinksRow>(
        "SELECT l.id, l.source_kind, l.source_id, l.target_kind, l.target_anchor, l.raw_text, l.snippet, l.created_at,
  ar.type AS source_type, ar.title AS source_title, ar.path AS source_path, ar.number AS source_number
FROM knowledge_links l
LEFT JOIN artifacts ar ON l.source_kind = 'artifact' AND ar.id = l.source_id
WHERE (l.source_kind <> 'artifact' OR (artifact_visible(ar.audience, ar.owner_user_id, $1::uuid)))
  AND (l.target_kind NOT IN ('artifact','section') OR EXISTS (SELECT 1 FROM artifacts dst WHERE dst.id = l.target_id AND artifact_visible(dst.audience, dst.owner_user_id, $1::uuid)))
  AND l.workspace_id = $2
  AND l.target_id = $3
  AND (l.target_kind = $4 OR ($4 = 'artifact' AND l.target_kind = 'section'))
ORDER BY l.created_at DESC, l.position
LIMIT 200",
    )
    .bind(pageview::from().user_id)
    .bind(ws)
    .bind(r.id)
    .bind(&r.kind)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    let mut out: Vec<Mention> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for row in rows {
        if row.source_kind == links::SOURCE_ARTIFACT && row.source_id == r.id {
            continue; // a page linking to its own sections
        }
        let key = format!("{}:{}", row.source_kind, row.source_id);
        let i = *at.entry(key).or_insert_with(|| {
            let a = stub_artifact(
                row.source_id,
                row.source_type.as_deref().unwrap_or(""),
                row.source_title.as_deref().unwrap_or(""),
                row.source_path.clone(),
                row.source_number,
            );
            out.push(Mention {
                source_kind: row.source_kind.clone(),
                source_id: row.source_id,
                source: links::artifact_target(&a, ""),
                snippets: Vec::new(),
                anchors: Vec::new(),
            });
            out.len() - 1
        });
        let m = &mut out[i];
        if m.snippets.len() < 3 && !m.snippets.contains(&row.snippet) {
            m.snippets.push(row.snippet.clone());
        }
        if row.target_kind == KIND_SECTION
            && !row.target_anchor.is_empty()
            && !m.anchors.contains(&row.target_anchor)
        {
            m.anchors.push(row.target_anchor.clone());
        }
    }
    Ok(out)
}

/// What an unlinked mention of a target looks like in text: `(phrases, link)`.
pub async fn phrases(
    conn: &mut PgConnection,
    ws: Uuid,
    r: &Ref,
) -> Result<(Vec<String>, String), AppError> {
    if r.kind != KIND_ARTIFACT {
        return Ok((Vec::new(), String::new())); // agents: names are too common to match as text
    }
    let viewer = pageview::from().user_id;
    let a = get_artifact(conn, ws, r.id, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    if let Some(id) = display_id(&a.r#type, a.number) {
        return Ok((vec![id.clone(), a.title.clone()], id));
    }
    if let Some(path) = &a.path {
        // Link by full path when another note shares the title.
        let same = find_notes_by_title(conn, ws, &a.title, viewer).await?;
        if same.len() > 1 {
            return Ok((vec![a.title.clone()], path.clone()));
        }
    }
    Ok((vec![a.title.clone()], a.title.clone()))
}

#[allow(clippy::expect_used)]
static CODE_OR_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)```.*?```|~~~.*?~~~|`[^`\n]*`|!?\[\[[^\]\n]*\]\]|\[[^\]\n]*\]\([^)\n]*\)|<[^>\n]*>",
    )
    .expect("static regex")
});

/// Go `strings.ToLower`: per character, so offsets match the original where
/// the mapping is one character.
fn lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut l = c.to_lowercase();
            match (l.next(), l.next()) {
                (Some(x), None) => x,
                _ => c,
            }
        })
        .collect()
}

/// The byte offset of the first mention of `phrase` that isn't already a
/// link, in code, or part of a longer word.
pub(crate) fn find_mention(body: &str, phrase: &str) -> Option<usize> {
    if phrase.len() < 3 {
        return None;
    }
    let mut masked = body.as_bytes().to_vec();
    for m in CODE_OR_LINK.find_iter(body) {
        for b in &mut masked[m.start()..m.end()] {
            if *b != b'\n' {
                *b = 0;
            }
        }
    }
    let masked = String::from_utf8(masked).ok()?;
    let lowered = lower(&masked);
    let needle = lower(phrase);
    let mut from = 0;
    loop {
        let i = lowered.get(from..)?.find(&needle)? + from;
        let end = i + needle.len();
        if boundary_before(&lowered, i) && boundary_after(&lowered, end) {
            return Some(i);
        }
        from = i + lowered[i..].chars().next().map_or(1, char::len_utf8);
    }
}

fn is_word(r: char) -> bool {
    r.is_alphabetic() || r.is_numeric() || r == '_' || r == '\0'
}

fn boundary_before(s: &str, pos: usize) -> bool {
    s.get(..pos)
        .and_then(|p| p.chars().next_back())
        .is_none_or(|r| !is_word(r))
}

fn boundary_after(s: &str, pos: usize) -> bool {
    s.get(pos..)
        .and_then(|p| p.chars().next())
        .is_none_or(|r| !is_word(r))
}

fn line_around(body: &str, at: usize) -> String {
    let start = body[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = body[at..].find('\n').map_or(body.len(), |e| e + at);
    let line = body[start..end].trim();
    let line = line
        .trim_start_matches(['-', '+', '>', '#', ' '])
        .replace("**", "");
    if line.chars().count() > 200 {
        return line.chars().take(200).collect::<String>() + "…";
    }
    line
}

#[derive(sqlx::FromRow)]
struct MentionCandidate {
    id: Uuid,
    r#type: String,
    title: String,
    path: Option<String>,
    number: Option<i32>,
    body_md: Option<String>,
}

/// How many pages the index offers per phrase before the SQL checks.
const MENTION_CANDIDATES: usize = 200;

/// Finds sources that name the target in plain text but don't link to it.
pub async fn unlinked_mentions(
    conn: &mut PgConnection,
    ws: Uuid,
    r: &Ref,
    linked: &[Mention],
) -> Result<Vec<Mention>, AppError> {
    let (phrases, _) = phrases(conn, ws, r).await?;
    let mut skip: std::collections::HashSet<Uuid> = [r.id].into();
    skip.extend(linked.iter().map(|m| m.source_id));
    let v = pageview::from();
    let mut out = Vec::new();
    for p in &phrases {
        // The index finds pages holding the words in order; the SQL keeps the
        // visible ones whose text really has the phrase.
        let quoted = p.replace('"', " ");
        if !quoted.chars().any(char::is_alphanumeric) {
            continue;
        }
        let mut req = SearchRequest::new(ws, format!("\"{}\"", quoted.trim()))
            .kinds([Kind::Artifact])
            .limit(MENTION_CANDIDATES)
            .snippets(false);
        if let Some(u) = v.user_id {
            req = req.viewer(u);
        }
        if !v.include_agent {
            req = req.exclude_tags(["audience:agent".to_owned()]);
        }
        let ids: Vec<Uuid> = vesper_search::search_conn(&mut *conn, req)
            .await
            .map_err(AppError::internal)?
            .hits
            .into_iter()
            .map(|h| h.id)
            .collect();
        if ids.is_empty() {
            continue;
        }
        let arts = sqlx::query_as::<_, MentionCandidate>(
            "SELECT ar.id, ar.type, ar.title, ar.path, ar.number, v.body_md
FROM artifacts ar JOIN artifact_versions v ON v.id = ar.current_version_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ($3::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $1 AND v.body_md IS NOT NULL AND ar.type <> 'mockup' AND ar.id <> $4
  AND ar.id = ANY($6::uuid[]) AND v.body_md ILIKE '%' || $5 || '%'
ORDER BY array_position($6::uuid[], ar.id)
LIMIT 50",
        )
        .bind(ws)
        .bind(v.user_id)
        .bind(v.include_agent)
        .bind(r.id)
        .bind(p)
        .bind(&ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
        for a in arts {
            let Some(body) = a.body_md.as_deref() else {
                continue;
            };
            if skip.contains(&a.id) {
                continue;
            }
            if let Some(i) = find_mention(body, p) {
                skip.insert(a.id);
                let art = stub_artifact(a.id, &a.r#type, &a.title, a.path.clone(), a.number);
                out.push(Mention {
                    source_kind: links::SOURCE_ARTIFACT.to_owned(),
                    source_id: a.id,
                    source: links::artifact_target(&art, ""),
                    snippets: vec![line_around(body, i)],
                    anchors: Vec::new(),
                });
            }
        }
    }
    Ok(out)
}

impl Service {
    /// Turns the first unlinked mention of a target in a source into a
    /// `[[link]]`: a new version of a markdown artifact.
    pub async fn link_mention(
        &self,
        ws: Uuid,
        user: Uuid,
        r: &Ref,
        source_kind: &str,
        source_id: Uuid,
    ) -> Result<(), AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let (phrases, link) = phrases(&mut conn, ws, r).await?;
        if source_kind != links::SOURCE_ARTIFACT {
            return Err(AppError::invalid(
                "source_kind",
                "only artifacts can be edited this way",
            ));
        }
        let art = get_artifact(&mut conn, ws, source_id, pageview::from().user_id)
            .await
            .map_err(|_| AppError::NotFound)?
            .ok_or(AppError::NotFound)?;
        let (body, _) = super::notes::current(&mut conn, &art).await?;
        drop(conn);
        let mut next = String::new();
        for p in &phrases {
            if let Some(i) = find_mention(&body, p) {
                let Some(written) = body.get(i..i + p.len()) else {
                    continue;
                };
                let repl = if written == link {
                    format!("[[{link}]]")
                } else {
                    format!("[[{link}|{written}]]")
                };
                next = format!("{}{}{}", &body[..i], repl, &body[i + p.len()..]);
                break;
            }
        }
        if next.is_empty() {
            return Err(AppError::invalid(
                "source",
                "no unlinked mention left to link",
            ));
        }
        let note = format!("Linked {link}");
        if art.r#type == "note" {
            self.save_as_user(
                ws,
                user,
                Save {
                    page_id: Some(art.id),
                    path: art.path.clone().unwrap_or_default(),
                    body: next,
                    note,
                    base_id: art.current_version_id,
                    ..Save::default()
                },
            )
            .await?;
            return Ok(());
        }
        self.artifacts
            .add_version(
                ws,
                &Actor {
                    kind: "user".into(),
                    id: user,
                },
                art.id,
                NewVersion {
                    note,
                    content: Content::markdown(next),
                    ..NewVersion::default()
                },
            )
            .await?;
        Ok(())
    }
}

/// Finds what a typed reference ("ADR-012", "PAY-214", a page title or path,
/// "@atlas") names. Unresolved refs are `NotFound`.
pub async fn lookup_ref(
    conn: &mut PgConnection,
    ws: Uuid,
    s: &str,
) -> Result<(Ref, Target), AppError> {
    let r = links::parse_ref(s);
    if let Ok(id) = Uuid::parse_str(&r.target) {
        let a = get_artifact(conn, ws, id, pageview::from().user_id)
            .await?
            .ok_or(AppError::NotFound)?;
        return Ok((
            Ref {
                kind: KIND_ARTIFACT.to_owned(),
                id,
            },
            links::artifact_target(&a, &section_slug(&r.anchor)),
        ));
    }
    let t = links::resolve(conn, ws, &r.target, &r.anchor).await?;
    let Some(id) = t.id.filter(|_| t.kind != KIND_UNRESOLVED) else {
        return Err(AppError::NotFound);
    };
    let kind = if t.kind == KIND_SECTION {
        KIND_ARTIFACT.to_owned()
    } else {
        t.kind.clone()
    };
    Ok((Ref { kind, id }, t))
}

fn section_slug(anchor: &str) -> String {
    if anchor.is_empty() {
        String::new()
    } else {
        links::slug(anchor)
    }
}
