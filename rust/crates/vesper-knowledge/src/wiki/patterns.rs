//! Port of `server/internal/wiki/patterns.go`.
//!
//! Patterns are curated, workspace-wide, atomic notes (architecture patterns,
//! coding styles): `Patterns/<Topic>/<Title>`. Agents propose them under
//! `Patterns/Proposed/<Title>`; an agent with `wiki:write` allowed publishes
//! or rejects them. They are separate from agent run notes (`agents/<handle>/`)
//! and project decisions (ADRs).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Agent, Artifact};
use vesper_harness::agentdef::{Mode, mode_for};
use vesper_search::{Kind, SearchRequest};

use super::notes::{MODE_CREATE, MODE_REPLACE, Save, SaveResult, current};
use super::queries::{
    agent_handles_by_ids, db, delete_artifact, delete_links_from_source, find_notes_by_title,
    list_notes, lock_artifact,
};
use super::service::Service;
use crate::artifacts::{Actor, PUBLISHED};
use crate::links::{self, normalize_path};

pub const PATTERNS_ROOT: &str = "Patterns/";
pub const PROPOSED_ROOT: &str = "Patterns/Proposed/";
const MAX_TITLE_RUNES: usize = 80;

/// The folders under `Patterns/`.
pub const PATTERN_TOPICS: [&str; 7] = [
    "Go",
    "React",
    "Postgres",
    "Testing",
    "API",
    "Architecture",
    "Process",
];

/// The body layout proposals follow after the header.
pub const PATTERN_TEMPLATE: &str =
    "## When to use\n\n## Rule\n\n## Example\n\n## When not to use\n\n## Related\n";

/// The canonical spelling of a topic.
pub fn valid_topic(t: &str) -> Result<&'static str, AppError> {
    let t = t.trim();
    PATTERN_TOPICS
        .iter()
        .find(|k| k.eq_ignore_ascii_case(t))
        .copied()
        .ok_or_else(|| {
            AppError::invalid(
                "topic",
                format!("must be one of {}", PATTERN_TOPICS.join(", ")),
            )
        })
}

/// A short, linkable title that can be one path segment.
pub fn valid_pattern_title(t: &str) -> Result<String, AppError> {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err(AppError::invalid(
            "title",
            "is required, e.g. Wrap errors with context",
        ));
    }
    if t.chars().count() > MAX_TITLE_RUNES {
        return Err(AppError::invalid(
            "title",
            format!("must be at most {MAX_TITLE_RUNES} characters: keep it short and imperative"),
        ));
    }
    if t.contains(['/', '\\', '[', ']', '#', '|', '^']) {
        return Err(AppError::invalid(
            "title",
            "can't contain / \\ [ ] # | or ^",
        ));
    }
    if t.eq_ignore_ascii_case("proposed") || t.starts_with('.') {
        return Err(AppError::invalid("title", "isn't a valid pattern title"));
    }
    Ok(t)
}

/// The path of a published pattern.
pub fn pattern_path(topic: &str, title: &str) -> Result<String, AppError> {
    let tp = valid_topic(topic)?;
    let ti = valid_pattern_title(title)?;
    Ok(format!("{PATTERNS_ROOT}{tp}/{ti}"))
}

/// The path of a pattern proposal.
pub fn proposed_path(title: &str) -> Result<String, AppError> {
    let ti = valid_pattern_title(title)?;
    Ok(format!("{PROPOSED_ROOT}{ti}"))
}

/// A parsed pattern path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternPathParts {
    /// Empty for a proposal.
    pub topic: String,
    pub title: String,
    pub proposed: bool,
}

/// Splits a path into topic and title. `proposed` is true for
/// `Patterns/Proposed/<Title>` (topic is then empty); `None` for anything else.
pub fn parse_pattern_path(path: &str) -> Option<PatternPathParts> {
    let norm = normalize_path(path);
    let segs: Vec<&str> = norm.split('/').collect();
    if segs.len() != 3 || !segs[0].eq_ignore_ascii_case("Patterns") {
        return None;
    }
    if segs[1].eq_ignore_ascii_case("Proposed") {
        return Some(PatternPathParts {
            topic: String::new(),
            title: segs[2].to_owned(),
            proposed: true,
        });
    }
    let t = valid_topic(segs[1]).ok()?;
    Some(PatternPathParts {
        topic: t.to_owned(),
        title: segs[2].to_owned(),
        proposed: false,
    })
}

/// Whether a path lives in the `Patterns/` area.
pub fn is_pattern_path(path: &str) -> bool {
    normalize_path(path).to_lowercase().starts_with("patterns/")
}

/// Lowercases, dedupes and checks the 2-5 tags of a pattern.
pub fn normalize_tags(tags: &[String]) -> Result<Vec<String>, AppError> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for t in tags {
        let t = t
            .trim_matches(|c| matches!(c, '#' | ',' | ' '))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
            .to_lowercase();
        if t.is_empty() || seen.contains(&t) {
            continue;
        }
        if t.contains([',', '[', ']', '|']) || t.chars().count() > 30 {
            return Err(AppError::invalid(
                "tags",
                format!("{t:?} isn't a valid tag: use short lowercase words"),
            ));
        }
        seen.insert(t.clone());
        out.push(t);
    }
    if out.len() < 2 || out.len() > 5 {
        return Err(AppError::invalid(
            "tags",
            "give 2 to 5 lowercase tags, e.g. errors, context",
        ));
    }
    Ok(out)
}

/// The Topic/Tags header every pattern body starts with.
pub fn pattern_header(topic: &str, tags: &[String]) -> String {
    format!("Topic: {topic}\nTags: {}\n\n", tags.join(", "))
}

/// Reads the Topic:/Tags: lines at the top of a body: `(topic, tags, rest)`.
/// `rest` is the body after them (and the blank lines that follow).
pub fn parse_header(body: &str) -> (String, Vec<String>, String) {
    let body = body.replace("\r\n", "\n");
    let lines: Vec<&str> = body.split('\n').collect();
    let mut topic = String::new();
    let mut tags: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i].trim();
        if l.is_empty() && topic.is_empty() && tags.is_empty() {
            i += 1;
            continue;
        }
        if let Some(v) = cut_field(l, "topic") {
            topic = v;
        } else if let Some(v) = cut_field(l, "tags") {
            for t in v.split(',') {
                let t = t.trim().to_lowercase();
                if !t.is_empty() {
                    tags.push(t);
                }
            }
        } else {
            break;
        }
        i += 1;
    }
    let rest = lines[i..].join("\n");
    (topic, tags, rest.trim_start_matches('\n').to_owned())
}

fn cut_field(line: &str, name: &str) -> Option<String> {
    let b = line.as_bytes();
    if b.len() > name.len()
        && b[..name.len()].eq_ignore_ascii_case(name.as_bytes())
        && b[name.len()] == b':'
    {
        return Some(line[name.len() + 1..].trim().to_owned());
    }
    None
}

#[allow(clippy::expect_used)]
pub(crate) static HEADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#{1,6}\s+(.*?)\s*#*\s*$").expect("static regex"));
#[allow(clippy::expect_used)]
static RELATED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^#{1,6}\s+related\s*$").expect("static regex"));

/// The first line of "When to use" (else of the body after the header).
pub fn summary(body: &str) -> String {
    let (_, _, rest) = parse_header(body);
    let lines: Vec<&str> = rest.split('\n').collect();
    let pick = |from: usize| -> String {
        for l in &lines[from..] {
            let l = l.trim();
            if l.is_empty() {
                continue;
            }
            if HEADING_RE.is_match(l) {
                break;
            }
            let l = l.trim_start_matches(['-', '*', '>']).trim();
            let r: Vec<char> = l.chars().collect();
            if r.len() > 200 {
                return r[..200].iter().collect::<String>() + "…";
            }
            return l.to_owned();
        }
        String::new()
    };
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = HEADING_RE.captures(l.trim())
            && m[1].eq_ignore_ascii_case("when to use")
        {
            let s = pick(i + 1);
            if !s.is_empty() {
                return s;
            }
        }
    }
    pick(0)
}

/// Builds a proposal body: header, the agent's text and, when the pattern
/// came from a ticket, a `[[KEY]]` link in Related.
pub fn compose_proposal(topic: &str, tags: &[String], body: &str, source_ticket: &str) -> String {
    let (_, _, rest) = parse_header(body);
    let mut rest = rest.trim().to_owned();
    if !source_ticket.is_empty() {
        let line = format!("- Source: [[{source_ticket}]]");
        if let Some(m) = RELATED_RE.find(&rest) {
            let end = m.end();
            rest = format!("{}\n{}{}", &rest[..end], line, &rest[end..]);
        } else {
            rest.push_str(&format!("\n\n## Related\n\n{line}"));
        }
    }
    format!("{}{}\n", pattern_header(topic, tags), rest)
}

// ------------------------------------------------------------ search

/// One published pattern as listed or found.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Pattern {
    #[serde(skip)]
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub topic: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub snippet: String,
    pub score: f64,
}

#[derive(sqlx::FromRow)]
struct FindPatternsRow {
    id: Uuid,
    title: String,
    path: Option<String>,
    body_md: Option<String>,
    /// How much links to the page lift its score: 1 + ln(1 + linking pages).
    boost: f64,
}

/// Searches published patterns (never proposals or other notes) with
/// typo-tolerant matching on title, tags and path plus full text, boosted by
/// links. An empty text lists them by topic then title. `topic` filters to one
/// folder; `limit` defaults to 10, max 50.
pub async fn find_patterns(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    topic: &str,
    limit: i64,
) -> Result<Vec<Pattern>, AppError> {
    let limit = if limit <= 0 || limit > 50 { 10 } else { limit };
    find_patterns_inner(conn, ws, text, topic, limit).await
}

async fn find_patterns_inner(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    topic: &str,
    limit: i64,
) -> Result<Vec<Pattern>, AppError> {
    let tp: Option<&str> = if topic.trim().is_empty() {
        None
    } else {
        Some(valid_topic(topic)?)
    };
    let v = pageview::from();
    let text = text.trim();
    // With text, the index ranks pages (typo-tolerant, title and path
    // weighted) and the SQL below keeps the ones that are visible published
    // patterns; without, it lists them by topic then title.
    let mut found: HashMap<Uuid, (f32, String)> = HashMap::new();
    let ids: Option<Vec<Uuid>> = if text.is_empty() {
        None
    } else {
        let mut req = SearchRequest::new(ws, text)
            .kinds([Kind::Artifact])
            .any_tags(["type:note".to_owned()])
            .limit(usize::try_from(limit.saturating_mul(4)).map_or(200, |n| n.clamp(200, 2000)))
            .typing();
        if let Some(u) = v.user_id {
            req = req.viewer(u);
        }
        let res = vesper_search::search_conn(&mut *conn, req)
            .await
            .map_err(AppError::internal)?;
        let ids = res.hits.iter().map(|h| h.id).collect();
        found.extend(res.hits.into_iter().map(|h| (h.id, (h.score, h.snippet))));
        Some(ids)
    };
    let rows = sqlx::query_as::<_, FindPatternsRow>(
        "SELECT ar.id, ar.title, ar.path, v.body_md,
  (1 + ln(1 + (SELECT count(DISTINCT (l.source_kind, l.source_id)) FROM knowledge_links l LEFT JOIN artifacts src ON l.source_kind = 'artifact' AND src.id = l.source_id
               WHERE (l.source_kind <> 'artifact' OR (artifact_visible(src.audience, src.owner_user_id, $1::uuid) AND ($2::boolean OR src.audience <> 'agent'))) AND l.target_id = ar.id AND l.target_kind IN ('artifact', 'section'))))::float8 AS boost
FROM artifacts ar JOIN artifact_versions v ON v.id = ar.current_version_id
WHERE artifact_visible(ar.audience, ar.owner_user_id, $1::uuid) AND ar.workspace_id = $5 AND ar.type = 'note' AND v.body_md IS NOT NULL
  AND lower(ar.path) LIKE 'patterns/%/%' AND lower(ar.path) NOT LIKE 'patterns/proposed/%'
  AND ($6::text IS NULL OR lower(split_part(ar.path, '/', 2)) = lower($6::text))
  AND ($4::uuid[] IS NULL OR ar.id = ANY($4::uuid[]))
ORDER BY lower(split_part(ar.path, '/', 2)), lower(ar.title)
LIMIT $3",
    )
    .bind(v.user_id)
    .bind(v.include_agent)
    .bind(if ids.is_some() {
        i32::MAX
    } else {
        limit as i32
    })
    .bind(ids.as_deref())
    .bind(ws)
    .bind(tp)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    // The stable sort keeps the topic-then-title order among equal scores.
    let mut rows: Vec<(FindPatternsRow, f32, String)> = rows
        .into_iter()
        .filter_map(|r| {
            if ids.is_none() {
                return Some((r, 0.0, String::new()));
            }
            let (score, snippet) = found.remove(&r.id)?;
            Some((r, score, snippet))
        })
        .collect();
    rows.sort_by(|a, b| {
        let (sa, sb) = (f64::from(a.1) * a.0.boost, f64::from(b.1) * b.0.boost);
        sb.total_cmp(&sa)
    });
    rows.truncate(usize::try_from(limit).unwrap_or(10));
    Ok(rows
        .into_iter()
        .map(|(r, idx_score, snippet)| {
            let score = f64::from(idx_score) * r.boost;
            let body = r.body_md.unwrap_or_default();
            let path = r.path.unwrap_or_default();
            let topic = parse_pattern_path(&path)
                .map(|p| p.topic)
                .unwrap_or_default();
            let (_, tags, _) = parse_header(&body);
            Pattern {
                id: r.id,
                title: r.title,
                path,
                topic,
                tags,
                summary: summary(&body),
                snippet,
                score,
            }
        })
        .collect())
}

/// One entry of a tag facet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

/// Bounds how many matches `browse_patterns` reads to build the facet before
/// filtering by tag.
const MAX_PATTERN_SCAN: i64 = 1000;

/// `find_patterns` with a tag filter (every tag must match) and the tag facet
/// of the text and topic matches, before the tag filter, most used first
/// (ties by name).
pub async fn browse_patterns(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    topic: &str,
    tags: &[String],
    limit: i64,
) -> Result<(Vec<Pattern>, Vec<TagCount>), AppError> {
    let limit = if limit <= 0 || limit > 50 { 10 } else { limit } as usize;
    let all = find_patterns_inner(conn, ws, text, topic, MAX_PATTERN_SCAN).await?;
    let want: HashSet<String> = tags
        .iter()
        .map(|t| {
            let t = t.trim();
            t.strip_prefix('#').unwrap_or(t).trim().to_lowercase()
        })
        .filter(|t| !t.is_empty())
        .collect();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::new();
    for p in all {
        let mut has = 0;
        let mut seen = HashSet::new();
        for t in &p.tags {
            if !seen.insert(t.clone()) {
                continue;
            }
            *counts.entry(t.clone()).or_default() += 1;
            if want.contains(t) {
                has += 1;
            }
        }
        if has == want.len() && out.len() < limit {
            out.push(p);
        }
    }
    let mut facet: Vec<TagCount> = counts
        .into_iter()
        .map(|(tag, count)| TagCount { tag, count })
        .collect();
    facet.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    Ok((out, facet))
}

// ------------------------------------------------------------ proposals

/// Whether an agent may publish and reject patterns: its `wiki:write` scope
/// must be allowed.
pub fn can_curate(scopes: &HashMap<String, Mode>) -> bool {
    let (mode, set) = mode_for(scopes.iter(), "wiki:write");
    set && mode == Mode::Allowed
}

fn err_not_curator() -> AppError {
    AppError::invalid(
        "scope",
        "only agents whose wiki:write scope is allowed can publish or reject patterns; propose with propose_pattern instead",
    )
}

/// A published pattern called `title`, in any topic.
async fn published_by_title(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
) -> Result<Option<Artifact>, AppError> {
    let notes = find_notes_by_title(conn, ws, title, pageview::from().user_id).await?;
    Ok(notes.into_iter().find(|n| {
        n.path
            .as_deref()
            .and_then(parse_pattern_path)
            .is_some_and(|p| !p.proposed)
    }))
}

/// An agent's suggested pattern.
#[derive(Debug, Clone, Default)]
pub struct Proposal {
    pub title: String,
    pub topic: String,
    pub tags: Vec<String>,
    pub body: String,
    /// Ticket key, linked in Related.
    pub source_ticket: String,
}

impl Service {
    /// Writes `Patterns/Proposed/<Title>`. It is always writable (like an
    /// agent's memory), whatever `wiki:write` says. The same agent can
    /// re-propose to revise; another agent's proposal or a published pattern
    /// with that title is an error.
    pub async fn propose_pattern(
        &self,
        agent: &Agent,
        input: Proposal,
    ) -> Result<SaveResult, AppError> {
        let topic = valid_topic(&input.topic)?;
        let title = valid_pattern_title(&input.title)?;
        let tags = normalize_tags(&input.tags)?;
        if input.body.trim().is_empty() {
            return Err(AppError::invalid(
                "body",
                "is required: follow the template (When to use, Rule, Example, When not to use, Related)",
            ));
        }
        let path = format!("{PROPOSED_ROOT}{title}");
        let body = compose_proposal(topic, &tags, &input.body, &input.source_ticket);
        let ws = agent.workspace_id;
        let viewer = pageview::from().user_id;
        let mut tx = self.begin(ws).await?;
        if let Some(pub_) = published_by_title(&mut tx, ws, &title).await? {
            return Err(AppError::invalid(
                "title",
                format!(
                    "a pattern called {title:?} is already published at {}; improve it with write_note (mode replace) or propose a different title",
                    pub_.path.unwrap_or_default()
                ),
            ));
        }
        let mut mode = MODE_CREATE;
        if let Some(ex) = links::get_note_by_path(&mut tx, ws, &path, viewer)
            .await?
            .filter(|ex| ex.current_version_id.is_some())
        {
            if ex.author_type != "agent" || ex.author_id != agent.id {
                return Err(AppError::invalid(
                    "title",
                    format!(
                        "{title:?} has already been proposed by someone else; pick a different title or wait for it to be reviewed"
                    ),
                ));
            }
            mode = MODE_REPLACE;
        }
        let res = self
            .write(
                &mut tx,
                ws,
                &Actor {
                    kind: "agent".into(),
                    id: agent.id,
                },
                Save {
                    path,
                    body,
                    mode: mode.to_owned(),
                    note: "Proposed pattern".to_owned(),
                    ..Save::default()
                },
                PUBLISHED,
            )
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(res)
    }

    /// Lists proposals waiting for review, oldest first.
    pub async fn list_proposed(&self, ws: Uuid) -> Result<Vec<ProposedPattern>, AppError> {
        let v = pageview::from();
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let notes = list_notes(&mut conn, ws, v.user_id, v.include_agent, None).await?;
        let prefix = PROPOSED_ROOT.to_lowercase();
        let rows: Vec<_> = notes
            .into_iter()
            .filter(|n| {
                n.published
                    && n.path
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().starts_with(&prefix))
            })
            .collect();
        let agent_ids: Vec<Uuid> = rows
            .iter()
            .filter(|n| n.author_type == "agent")
            .map(|n| n.author_id)
            .collect();
        let mut handles: HashMap<Uuid, String> = HashMap::new();
        if !agent_ids.is_empty() {
            for (id, h) in agent_handles_by_ids(&mut conn, ws, &agent_ids).await? {
                handles.insert(id, format!("@{h}"));
            }
        }
        let mut out: Vec<ProposedPattern> = rows
            .into_iter()
            .map(|n| ProposedPattern {
                proposer: handles
                    .get(&n.author_id)
                    .cloned()
                    .unwrap_or_else(|| "a person".to_owned()),
                title: n.title,
                path: n.path.unwrap_or_default(),
                updated_at: n.updated_at,
            })
            .collect();
        out.sort_by_key(|p| p.updated_at); // stable
        Ok(out)
    }

    /// Moves a proposal to `Patterns/<Topic>/<Title>` (optionally with an
    /// edited title, topic or body) and deletes the proposal. It fails if a
    /// published page already has that path or title.
    pub async fn publish_pattern(
        &self,
        agent: &Agent,
        scopes: &HashMap<String, Mode>,
        input: PublishInput,
    ) -> Result<SaveResult, AppError> {
        if !can_curate(scopes) {
            return Err(err_not_curator());
        }
        let ws = agent.workspace_id;
        let viewer = pageview::from().user_id;
        let mut tx = self.begin(ws).await?;
        let (prop, cur) = load_proposal(&mut tx, ws, &input.proposed_title).await?;
        let body = if input.body.trim().is_empty() {
            cur.clone()
        } else {
            input.body.clone()
        };
        let (mut h_topic, mut h_tags, rest) = parse_header(&body);
        // An edited body may omit the header: fall back to the proposal's.
        let (p_topic, p_tags, _) = parse_header(&cur);
        if h_tags.is_empty() {
            h_tags = p_tags;
        }
        h_topic = first_non_empty(&[&h_topic, &p_topic]);
        let topic = first_non_empty(&[&input.topic, &h_topic]);
        if topic.is_empty() {
            return Err(AppError::invalid(
                "topic",
                format!(
                    "the proposal has no Topic line: pass topic ({})",
                    PATTERN_TOPICS.join(", ")
                ),
            ));
        }
        let title = first_non_empty(&[&input.title, &prop.title]);
        let path = pattern_path(&topic, &title)?;
        let tags = normalize_tags(&h_tags)?;
        let (topic, title) = parse_pattern_path(&path)
            .map(|p| (p.topic, p.title))
            .unwrap_or_default();
        if let Some(pub_) = published_by_title(&mut tx, ws, &title).await? {
            return Err(AppError::conflict(format!(
                "a pattern called {title:?} is already published at {}; merge into it with write_note (mode replace) and reject_pattern this proposal",
                pub_.path.unwrap_or_default()
            )));
        }
        if let Some(ex) = links::get_note_by_path(&mut tx, ws, &path, viewer).await?
            && ex.id != prop.id
        {
            return Err(AppError::conflict(format!(
                "{path} already exists; merge into it with write_note (mode replace) and reject_pattern this proposal"
            )));
        }
        let res = self
            .write(
                &mut tx,
                ws,
                &Actor {
                    kind: "agent".into(),
                    id: agent.id,
                },
                Save {
                    path,
                    body: format!("{}{}\n", pattern_header(&topic, &tags), rest.trim()),
                    mode: MODE_CREATE.to_owned(),
                    note: format!("Published from {PROPOSED_ROOT}{}", prop.title),
                    ..Save::default()
                },
                PUBLISHED,
            )
            .await?;
        remove_proposal(&mut tx, &prop).await?;
        tx.commit().await.map_err(db)?;
        Ok(res)
    }

    /// Deletes a proposal and returns who proposed it. The caller relays the
    /// reason.
    pub async fn reject_pattern(
        &self,
        agent: &Agent,
        scopes: &HashMap<String, Mode>,
        title: &str,
    ) -> Result<String, AppError> {
        if !can_curate(scopes) {
            return Err(err_not_curator());
        }
        let ws = agent.workspace_id;
        let mut tx = self.begin(ws).await?;
        let (prop, _) = load_proposal(&mut tx, ws, title).await?;
        let mut proposer = "a person".to_owned();
        if prop.author_type == "agent"
            && let Ok(hs) = agent_handles_by_ids(&mut tx, ws, &[prop.author_id]).await
            && hs.len() == 1
        {
            proposer = format!("@{}", hs[0].1);
        }
        remove_proposal(&mut tx, &prop).await?;
        tx.commit().await.map_err(db)?;
        Ok(proposer)
    }
}

/// One waiting proposal.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProposedPattern {
    pub title: String,
    pub path: String,
    pub proposer: String,
    pub updated_at: DateTime<Utc>,
}

/// Says which proposal to publish and what to change on the way.
#[derive(Debug, Clone, Default)]
pub struct PublishInput {
    pub proposed_title: String,
    /// Optional: rename.
    pub title: String,
    /// Optional: override the proposal's topic.
    pub topic: String,
    /// Optional: replaces the proposal's body.
    pub body: String,
}

/// Locks the proposal page and returns it with its current body.
async fn load_proposal(
    conn: &mut PgConnection,
    ws: Uuid,
    title: &str,
) -> Result<(Artifact, String), AppError> {
    let path = proposed_path(title)?;
    let viewer = pageview::from().user_id;
    let a = links::get_note_by_path(conn, ws, &path, viewer)
        .await?
        .filter(|a| a.current_version_id.is_some())
        .ok_or_else(|| {
            AppError::invalid(
                "proposed_title",
                format!(
                    "no proposed pattern called {title:?}; list_proposed_patterns shows what is waiting"
                ),
            )
        })?;
    let a = lock_artifact(conn, ws, a.id, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    let (body, _) = current(conn, &a).await?;
    Ok((a, body))
}

/// Deletes a proposal for good: the page, its versions and the links it made.
async fn remove_proposal(conn: &mut PgConnection, a: &Artifact) -> Result<(), AppError> {
    delete_links_from_source(conn, "artifact", a.id).await?;
    delete_artifact(conn, a.workspace_id, a.id).await
}

fn first_non_empty(ss: &[&str]) -> String {
    ss.iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiki::test_support::setup;

    fn is_invalid<T>(r: &Result<T, AppError>) -> bool {
        matches!(r, Err(AppError::Invalid { .. }))
    }

    #[test]
    fn paths_and_header() {
        assert_eq!(
            pattern_path("go", "  Wrap errors   with context ").expect("path"),
            "Patterns/Go/Wrap errors with context"
        );
        assert!(is_invalid(&pattern_path("Cooking", "Boil water")));
        let long = "x".repeat(81);
        for bad in ["", "a/b", "Has [[link]]", "Proposed", long.as_str()] {
            assert!(
                is_invalid(&valid_pattern_title(bad)),
                "title {bad:?} accepted"
            );
        }
        assert_eq!(
            proposed_path("Wrap errors").expect("path"),
            "Patterns/Proposed/Wrap errors"
        );
        let p = parse_pattern_path("Patterns/Go/Wrap errors").expect("parsed");
        assert_eq!(
            (p.topic.as_str(), p.title.as_str(), p.proposed),
            ("Go", "Wrap errors", false)
        );
        let p = parse_pattern_path("patterns/proposed/Foo").expect("parsed");
        assert_eq!(
            (p.topic.as_str(), p.title.as_str(), p.proposed),
            ("", "Foo", true)
        );
        for bad in [
            "Patterns/Cooking/Foo",
            "Patterns/Go",
            "agents/atlas/Patterns/Go",
        ] {
            assert!(parse_pattern_path(bad).is_none(), "{bad}");
        }

        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let tags = normalize_tags(&s(&["Errors", " #context", "errors", "ctx"])).expect("tags");
        assert_eq!(tags, s(&["errors", "context", "ctx"]));
        assert!(is_invalid(&normalize_tags(&s(&["one"]))));
        assert!(is_invalid(&normalize_tags(&s(&[
            "a", "b", "c", "d", "e", "f"
        ]))));

        let body = compose_proposal(
            "Go",
            &tags,
            "## When to use\n\n- Any error crossing a package boundary.\n\n## Rule\n\nWrap it.\n\n## Related\n",
            "PAY-214",
        );
        let (topic, ptags, rest) = parse_header(&body);
        assert_eq!(topic, "Go");
        assert_eq!(ptags, tags);
        assert!(rest.starts_with("## When to use"));
        assert!(body.starts_with("Topic: Go\nTags: errors, context, ctx\n\n"));
        assert!(body.contains("## Related\n- Source: [[PAY-214]]"));
        assert_eq!(summary(&body), "Any error crossing a package boundary.");
        // A header the agent included itself isn't doubled.
        let again = compose_proposal("Go", &tags, &body, "PAY-1");
        assert_eq!(again.matches("Topic:").count(), 1);
        assert!(again.contains("[[PAY-1]]"));
        assert!(
            compose_proposal("Go", &tags, "## Rule\n\nx", "PAY-2")
                .contains("## Related\n\n- Source: [[PAY-2]]")
        );
    }

    #[tokio::test]
    async fn find_patterns_search() {
        let Some(e) = setup().await else { return };
        let mk = |path: &'static str,
                  topic: &'static str,
                  tags: &'static str,
                  when: &'static str| {
            let e = &e;
            async move {
                e.save(
                    path,
                    &format!(
                        "Topic: {topic}\nTags: {tags}\n\n## When to use\n\n{when}\n\n## Rule\n\nDo the thing.\n"
                    ),
                )
                .await;
            }
        };
        mk(
            "Patterns/Go/Wrap errors with context",
            "Go",
            "errors, context, ctx, wrapping",
            "Returning an error across a function boundary.",
        )
        .await;
        mk(
            "Patterns/Postgres/Use pgx for database access",
            "Postgres",
            "pgx, postgres, database",
            "Any code talking to Postgres.",
        )
        .await;
        mk(
            "Patterns/Testing/Use throwaway databases in tests",
            "Testing",
            "testing, database, integration",
            "Integration tests that need real SQL.",
        )
        .await;
        mk(
            "Patterns/React/Keep server state out of components",
            "React",
            "react, state, query",
            "Fetching data in the UI.",
        )
        .await;
        // Never returned: proposals, notes outside Patterns/, agent memory.
        mk(
            "Patterns/Proposed/Wrap errors in handlers",
            "Go",
            "errors, handlers",
            "Proposal text about pgx and errors.",
        )
        .await;
        e.save(
            "Architecture/ADR - pgx everywhere",
            "We use pgx and wrap errors with context. Tags: pgx",
        )
        .await;
        e.save(
            "agents/atlas/pgx notes",
            "Topic: Go\nTags: pgx, errors\n\npgx wrap errors",
        )
        .await;

        let mut conn = e.pool().acquire().await.expect("conn");
        macro_rules! titles {
            ($q:expr, $topic:expr) => {{
                let ps = find_patterns(&mut conn, e.ws, $q, $topic, 0)
                    .await
                    .expect("find");
                for p in &ps {
                    assert!(
                        p.path.starts_with("Patterns/")
                            && !p.path.starts_with("Patterns/Proposed/"),
                        "{} returned {}",
                        $q,
                        p.path
                    );
                }
                ps.into_iter().map(|p| p.title).collect::<Vec<_>>()
            }};
        }
        for (q, want) in [
            ("pgx", "Use pgx for database access"),
            ("ctx", "Wrap errors with context"),
            ("eror wrap", "Wrap errors with context"),
            ("wrap err", "Wrap errors with context"),
            ("pgs database", "Use pgx for database access"),
            ("throwaway", "Use throwaway databases in tests"),
            ("databse tests", "Use throwaway databases in tests"),
            ("reac", "Keep server state out of components"),
        ] {
            let got = titles!(q, "");
            assert_eq!(got.first().map(String::as_str), Some(want), "{q}: {got:?}");
        }
        assert!(titles!("kubernetes operators", "").is_empty());

        let all = find_patterns(&mut conn, e.ws, "", "", 0)
            .await
            .expect("all");
        let order: Vec<String> = all
            .iter()
            .map(|p| format!("{}/{}", p.topic, p.title))
            .collect();
        assert_eq!(
            order,
            [
                "Go/Wrap errors with context",
                "Postgres/Use pgx for database access",
                "React/Keep server state out of components",
                "Testing/Use throwaway databases in tests"
            ]
        );
        let g = &all[0];
        assert_eq!(g.tags, ["errors", "context", "ctx", "wrapping"]);
        assert_eq!(g.summary, "Returning an error across a function boundary.");
        assert_eq!(g.path, "Patterns/Go/Wrap errors with context");

        assert_eq!(
            titles!("", "react"),
            ["Keep server state out of components"]
        );
        assert_eq!(
            titles!("database", "Testing"),
            ["Use throwaway databases in tests"]
        );
        assert!(is_invalid(
            &find_patterns(&mut conn, e.ws, "x", "Cooking", 5).await
        ));
        assert_eq!(
            find_patterns(&mut conn, e.ws, "", "", 2)
                .await
                .expect("limit")
                .len(),
            2
        );

        let (out, facet) = browse_patterns(&mut conn, e.ws, "", "", &["database".to_owned()], 0)
            .await
            .expect("browse");
        assert_eq!(out.len(), 2);
        assert_eq!(
            facet[0],
            TagCount {
                tag: "database".into(),
                count: 2
            }
        );
    }

    #[tokio::test]
    async fn propose_and_publish() {
        let Some(e) = setup().await else { return };
        let (atlas, echo) = (e.agent("atlas").await, e.agent("echo").await);
        let curator: HashMap<String, Mode> = [("wiki:write".to_owned(), Mode::Allowed)].into();
        let propose = |a: &Agent, title: &str| {
            let svc = e.svc.clone();
            let a = a.clone();
            let title = title.to_owned();
            async move {
                svc.propose_pattern(
                    &a,
                    Proposal {
                        title,
                        topic: "go".into(),
                        tags: vec!["errors".into(), "context".into()],
                        body: "## When to use\n\nAlways.\n\n## Rule\n\nWrap.".into(),
                        source_ticket: "PAY-214".into(),
                    },
                )
                .await
            }
        };
        let res = propose(&atlas, "Wrap errors with context")
            .await
            .expect("propose");
        assert_eq!(
            res.note.path.as_deref(),
            Some("Patterns/Proposed/Wrap errors with context")
        );
        assert_eq!(res.state, "published");
        let ls = e.links_from(res.note.id).await;
        assert_eq!(ls.len(), 1);
        assert_eq!(ls[0].raw_text, "[[PAY-214]]");
        propose(&atlas, "Wrap errors with context")
            .await
            .expect("same agent revises");
        assert!(is_invalid(
            &propose(&echo, "Wrap errors with context").await
        ));
        assert!(is_invalid(
            &e.svc
                .propose_pattern(
                    &atlas,
                    Proposal {
                        title: "X pattern".into(),
                        topic: "Cooking".into(),
                        tags: vec!["a".into(), "b".into()],
                        body: "x".into(),
                        ..Proposal::default()
                    }
                )
                .await
        ));
        {
            let mut c = e.pool().acquire().await.expect("conn");
            assert!(
                find_patterns(&mut c, e.ws, "wrap", "", 0)
                    .await
                    .expect("find")
                    .is_empty()
            );
        }
        let list = e.svc.list_proposed(e.ws).await.expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].proposer, "@atlas");
        assert_eq!(list[0].title, "Wrap errors with context");

        let denied: HashMap<String, Mode> =
            [("wiki:write".to_owned(), Mode::RequiresApproval)].into();
        let pi = |t: &str| PublishInput {
            proposed_title: t.into(),
            ..PublishInput::default()
        };
        assert!(is_invalid(
            &e.svc
                .publish_pattern(&echo, &denied, pi("Wrap errors with context"))
                .await
        ));
        assert!(is_invalid(
            &e.svc
                .reject_pattern(&echo, &HashMap::new(), "Wrap errors with context")
                .await
        ));
        assert!(is_invalid(
            &e.svc.publish_pattern(&echo, &curator, pi("Nope")).await
        ));

        let pub_ = e
            .svc
            .publish_pattern(
                &echo,
                &curator,
                PublishInput {
                    proposed_title: "Wrap errors with context".into(),
                    topic: "Architecture".into(),
                    title: "Wrap errors at boundaries".into(),
                    ..PublishInput::default()
                },
            )
            .await
            .expect("publish");
        assert_eq!(
            pub_.note.path.as_deref(),
            Some("Patterns/Architecture/Wrap errors at boundaries")
        );
        {
            let mut c = e.pool().acquire().await.expect("conn");
            let ps = find_patterns(&mut c, e.ws, "boundaries", "", 0)
                .await
                .expect("find");
            assert_eq!(ps.len(), 1);
            assert_eq!(ps[0].topic, "Architecture");
            assert_eq!(ps[0].tags, ["errors", "context"]);
            assert!(
                links::get_note_by_path(
                    &mut c,
                    e.ws,
                    "Patterns/Proposed/Wrap errors with context",
                    None
                )
                .await
                .expect("q")
                .is_none(),
                "proposal page still exists"
            );
        }
        assert!(e.svc.list_proposed(e.ws).await.expect("list").is_empty());

        // A published title can't be proposed again or published over.
        assert!(is_invalid(
            &propose(&atlas, "Wrap errors at boundaries").await
        ));
        propose(&atlas, "Another idea").await.expect("propose");
        assert!(
            e.svc
                .publish_pattern(
                    &echo,
                    &curator,
                    PublishInput {
                        proposed_title: "Another idea".into(),
                        topic: "Architecture".into(),
                        title: "Wrap errors at boundaries".into(),
                        ..PublishInput::default()
                    }
                )
                .await
                .is_err()
        );
        // Edited body without a header keeps the proposal's tags.
        let pub_ = e
            .svc
            .publish_pattern(
                &echo,
                &curator,
                PublishInput {
                    proposed_title: "Another idea".into(),
                    body: "## When to use\n\nEdited.".into(),
                    ..PublishInput::default()
                },
            )
            .await
            .expect("publish edited");
        assert_eq!(pub_.note.path.as_deref(), Some("Patterns/Go/Another idea"));

        propose(&atlas, "Bad idea").await.expect("propose");
        let who = e
            .svc
            .reject_pattern(&echo, &curator, "Bad idea")
            .await
            .expect("reject");
        assert_eq!(who, "@atlas");
        assert!(e.svc.list_proposed(e.ws).await.expect("list").is_empty());
    }
}
