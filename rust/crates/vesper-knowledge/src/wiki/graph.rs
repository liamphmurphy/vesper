//! Port of `server/internal/wiki/graph.go`: the local link graph, knowledge
//! search, the ⌘K palette and `[[` autocomplete.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_search::{Hit as VsHit, Kind, SearchRequest};

use super::backlinks::{Ref, stub_artifact};
use super::queries::db;
use crate::links::{self, KIND_AGENT, KIND_ARTIFACT, Target, note_href};

/// One thing in the link graph.
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    /// `kind:id`.
    pub key: String,
    /// Distance from the centre.
    pub hop: i32,
    pub target: Target,
}

/// A resolved link between two nodes (source → target).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
}

const MAX_GRAPH_NODES: usize = 60;

fn node_key(kind: &str, id: Uuid) -> String {
    format!("{kind}:{id}")
}

#[derive(sqlx::FromRow)]
struct GraphEdgesRow {
    source_kind: String,
    source_id: Uuid,
    target_kind: String,
    target_id: Uuid,
}

/// Everything within `depth` (1–2) links of a centre node, in either
/// direction, capped at 60 nodes nearest first.
pub async fn local_graph(
    conn: &mut PgConnection,
    ws: Uuid,
    centre: &Ref,
    depth: i32,
) -> Result<(Vec<Node>, Vec<Edge>), AppError> {
    let depth = depth.clamp(1, 2);
    let v = pageview::from();
    let centre_key = node_key(&centre.kind, centre.id);
    let mut hop: HashMap<String, i32> = HashMap::from([(centre_key.clone(), 0)]);
    let mut ids: HashMap<String, Ref> = HashMap::from([(centre_key, centre.clone())]);
    let mut edges: BTreeSet<Edge> = BTreeSet::new();
    let mut frontier = vec![centre.id];
    let mut d = 1;
    while d <= depth && !frontier.is_empty() {
        let rows = sqlx::query_as::<_, GraphEdgesRow>(
            "SELECT DISTINCT
  l.source_kind::text AS source_kind,
  l.source_id::uuid AS source_id,
  CASE WHEN l.target_kind = 'section' THEN 'artifact' ELSE l.target_kind END::text AS target_kind,
  l.target_id::uuid AS target_id
FROM knowledge_links l
WHERE (l.source_kind <> 'artifact' OR EXISTS (SELECT 1 FROM artifacts src WHERE src.id = l.source_id AND artifact_visible(src.audience, src.owner_user_id, $1::uuid) AND ($2::boolean OR src.audience <> 'agent')))
 AND (l.target_kind NOT IN ('artifact','section') OR EXISTS (SELECT 1 FROM artifacts dst WHERE dst.id = l.target_id AND artifact_visible(dst.audience, dst.owner_user_id, $1::uuid) AND ($2::boolean OR dst.audience <> 'agent')))
 AND l.workspace_id = $3 AND l.target_kind <> 'unresolved'
  AND (
    l.source_id = ANY($4::uuid[])
    OR l.target_id = ANY($4::uuid[])
  )",
        )
        .bind(v.user_id)
        .bind(v.include_agent)
        .bind(ws)
        .bind(&frontier)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
        frontier = Vec::new();
        for r in rows {
            let from = node_key(&r.source_kind, r.source_id);
            let to = node_key(&r.target_kind, r.target_id);
            if from == to {
                continue;
            }
            for (key, rf) in [
                (
                    &from,
                    Ref {
                        kind: r.source_kind.clone(),
                        id: r.source_id,
                    },
                ),
                (
                    &to,
                    Ref {
                        kind: r.target_kind.clone(),
                        id: r.target_id,
                    },
                ),
            ] {
                if !hop.contains_key(key) {
                    if hop.len() >= MAX_GRAPH_NODES {
                        continue;
                    }
                    hop.insert(key.clone(), d);
                    frontier.push(rf.id);
                    ids.insert(key.clone(), rf);
                }
            }
            if hop.contains_key(&from) && hop.contains_key(&to) {
                edges.insert(Edge { from, to });
            }
        }
        d += 1;
    }

    let targets = hydrate(conn, ws, &ids).await?;
    let mut nodes: Vec<Node> = hop
        .into_iter()
        .filter_map(|(key, h)| {
            // A missing target was deleted since the link was written.
            targets.get(&key).map(|t| Node {
                key: key.clone(),
                hop: h,
                target: t.clone(),
            })
        })
        .collect();
    nodes.sort_by(|a, b| a.hop.cmp(&b.hop).then_with(|| a.key.cmp(&b.key)));
    let out = edges
        .into_iter()
        .filter(|e| targets.contains_key(&e.from) && targets.contains_key(&e.to))
        .collect();
    Ok((nodes, out))
}

async fn hydrate(
    conn: &mut PgConnection,
    ws: Uuid,
    refs: &HashMap<String, Ref>,
) -> Result<HashMap<String, Target>, AppError> {
    let mut by: BTreeMap<&str, Vec<Uuid>> = BTreeMap::new();
    for r in refs.values() {
        by.entry(r.kind.as_str()).or_default().push(r.id);
    }
    let v = pageview::from();
    let mut out = HashMap::new();
    if let Some(ids) = by.get(KIND_ARTIFACT) {
        #[allow(clippy::type_complexity)]
        let rows: Vec<(Uuid, String, String, Option<String>, Option<i32>)> = sqlx::query_as(
            "SELECT id, type, title, path, number FROM artifacts WHERE workspace_id = $1 AND artifact_visible(audience, owner_user_id, $2::uuid) AND ($3::boolean OR audience <> 'agent') AND id = ANY($4::uuid[])",
        )
        .bind(ws)
        .bind(v.user_id)
        .bind(v.include_agent)
        .bind(ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
        for (id, typ, title, path, number) in rows {
            let a = stub_artifact(id, &typ, &title, path, number);
            out.insert(node_key(KIND_ARTIFACT, id), links::artifact_target(&a, ""));
        }
    }
    if let Some(ids) = by.get(KIND_AGENT) {
        let rows: Vec<(Uuid, String, String, i32)> = sqlx::query_as(
            "SELECT id, name, handle, color_index FROM agents WHERE workspace_id = $1 AND id = ANY($2::uuid[])",
        )
        .bind(ws)
        .bind(ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(db)?;
        for (id, name, handle, color_index) in rows {
            out.insert(
                node_key(KIND_AGENT, id),
                Target {
                    kind: KIND_AGENT.to_owned(),
                    id: Some(id),
                    title: name,
                    display_id: format!("@{handle}"),
                    href: format!("/agents/{handle}"),
                    color_index,
                    ..Target::default()
                },
            );
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ search

/// One knowledge search result.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    #[serde(flatten)]
    pub target: Target,
    pub snippet: String,
    pub score: f64,
}

#[derive(sqlx::FromRow)]
struct SearchRow {
    id: Uuid,
    r#type: String,
    title: String,
    path: Option<String>,
    number: Option<i32>,
    updated_at: DateTime<Utc>,
    snippet: String,
    score: f64,
    total: i32,
}

#[allow(clippy::too_many_arguments)]
async fn search_knowledge_artifacts(
    conn: &mut PgConnection,
    q: &str,
    fuzzy: bool,
    ws: Uuid,
    types: Option<&[String]>,
    per_group: i32,
    lim: i32,
) -> Result<Vec<SearchRow>, AppError> {
    let v = pageview::from();
    let q = q.trim();
    let per_group = usize::try_from(per_group).unwrap_or(0);
    let want_notes = types.is_none_or(|t| t.iter().any(|x| x == "note"));
    let other_types: Option<Vec<String>> =
        types.map(|t| t.iter().filter(|x| *x != "note").cloned().collect());
    let want_other = other_types.as_ref().is_none_or(|t| !t.is_empty());
    // The index overfetches because the visibility check below drops some.
    let want = (per_group * 4).clamp(50, 500);

    let mut groups: Vec<(Vec<VsHit>, usize)> = Vec::new();
    let mut ids: Option<Vec<Uuid>> = None;
    if !q.is_empty() {
        if want_notes {
            groups.push(ranked_group(conn, ws, q, fuzzy, true, None, want).await?);
        }
        if want_other {
            groups
                .push(ranked_group(conn, ws, q, fuzzy, false, other_types.as_deref(), want).await?);
        }
        ids = Some(
            groups
                .iter()
                .flat_map(|g| g.0.iter().map(|h| h.id))
                .collect(),
        );
    }
    let cands: Vec<CandidateRow> = sqlx::query_as(
        "SELECT ar.id, ar.type, ar.title, ar.path, ar.number, ar.updated_at,
  CASE WHEN $6::uuid[] IS NULL THEN 0 ELSE
    (SELECT count(DISTINCT (l.source_kind, l.source_id)) FROM knowledge_links l LEFT JOIN artifacts src ON l.source_kind = 'artifact' AND src.id = l.source_id
      WHERE (l.source_kind <> 'artifact' OR (artifact_visible(src.audience, src.owner_user_id, $1::uuid) AND ($2::boolean OR src.audience <> 'agent'))) AND l.target_id = ar.id AND l.target_kind IN ('artifact', 'section'))
  END::bigint AS links,
  count(*) OVER (PARTITION BY ar.type = 'note')::bigint AS total
FROM artifacts ar
WHERE artifact_visible(ar.audience, ar.owner_user_id, $1::uuid) AND ($2::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $3 AND ar.current_version_id IS NOT NULL
  AND ($4::text[] IS NULL OR ar.type = ANY($4::text[]))
  AND ($6::uuid[] IS NULL OR ar.id = ANY($6::uuid[]))
ORDER BY ar.updated_at DESC
LIMIT $5",
    )
    .bind(v.user_id)
    .bind(v.include_agent)
    .bind(ws)
    .bind(types)
    .bind(if ids.is_some() { 2000_i64 } else { 1000 })
    .bind(ids.as_deref())
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;

    let mut rows: Vec<SearchRow> = Vec::new();
    let by_score = |a: &SearchRow, b: &SearchRow| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    };
    if ids.is_none() {
        // No text: everything visible, newest first, capped per group.
        for notes in [true, false] {
            let mut g: Vec<SearchRow> = cands
                .iter()
                .filter(|c| (c.r#type == "note") == notes)
                .map(|c| {
                    let mut r = c.to_row(String::new(), 0.0);
                    r.total = i32::try_from(c.total).unwrap_or(i32::MAX);
                    r
                })
                .collect();
            g.truncate(per_group);
            rows.extend(g);
        }
    } else {
        let by_id: HashMap<Uuid, &CandidateRow> = cands.iter().map(|c| (c.id, c)).collect();
        for (found, matched) in groups {
            let mut g: Vec<SearchRow> = found
                .iter()
                .filter_map(|h| {
                    let c = by_id.get(&h.id)?;
                    // Well-linked pages rank higher.
                    let boost = 1.0 + (1.0 + c.links as f64).ln();
                    Some(c.to_row(h.snippet.clone(), f64::from(h.score) * boost))
                })
                .collect();
            // Candidates the visibility check dropped never counted.
            let dropped = found.len() - g.len();
            let total = i32::try_from(matched.saturating_sub(dropped)).unwrap_or(i32::MAX);
            g.sort_by(by_score);
            g.truncate(per_group);
            for r in &mut g {
                r.total = total;
            }
            rows.extend(g);
        }
    }
    rows.sort_by(by_score);
    rows.truncate(usize::try_from(lim).unwrap_or(0));
    Ok(rows)
}

/// A page the index ranked, as Postgres sees it: visible to the viewer, with
/// how many pages link to it.
#[derive(sqlx::FromRow)]
struct CandidateRow {
    id: Uuid,
    r#type: String,
    title: String,
    path: Option<String>,
    number: Option<i32>,
    updated_at: DateTime<Utc>,
    links: i64,
    total: i64,
}

impl CandidateRow {
    fn to_row(&self, snippet: String, score: f64) -> SearchRow {
        SearchRow {
            id: self.id,
            r#type: self.r#type.clone(),
            title: self.title.clone(),
            path: self.path.clone(),
            number: self.number,
            updated_at: self.updated_at,
            snippet,
            score,
            total: 0,
        }
    }
}

/// The index's top pages of one group (notes, or every other type), best
/// first, and how many pages of the group it matched in all.
async fn ranked_group(
    conn: &mut PgConnection,
    ws: Uuid,
    q: &str,
    typing: bool,
    notes: bool,
    other_types: Option<&[String]>,
    want: usize,
) -> Result<(Vec<VsHit>, usize), AppError> {
    let v = pageview::from();
    let mut req = SearchRequest::new(ws, q)
        .kinds([Kind::Artifact])
        .limit(want)
        .per_kind(true);
    if typing {
        req = req.typing();
    }
    if let Some(u) = v.user_id {
        req = req.viewer(u);
    }
    let mut exclude = Vec::new();
    if !v.include_agent {
        exclude.push("audience:agent".to_owned());
    }
    if notes {
        req = req.any_tags(["type:note".to_owned()]);
    } else {
        exclude.push("type:note".to_owned());
        if let Some(t) = other_types {
            req = req.any_tags(t.iter().map(|t| format!("type:{t}")));
        }
    }
    let res = vesper_search::search_conn(conn, req.exclude_tags(exclude))
        .await
        .map_err(AppError::internal)?;
    let total = res
        .counts
        .get(Kind::Artifact.as_str())
        .map_or(res.hits.len(), |n| *n as usize);
    Ok((res.hits, total))
}

fn row_target(r: &SearchRow) -> Target {
    links::artifact_target(
        &stub_artifact(r.id, &r.r#type, &r.title, r.path.clone(), r.number),
        "",
    )
}

/// Full-text search over artifacts (notes included), with well-linked pages
/// ranked higher. `kinds` filters by artifact type; empty means everything.
pub async fn search(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    kinds: &[String],
    limit: i64,
) -> Result<Vec<Hit>, AppError> {
    search_inner(conn, ws, text, kinds, limit, false).await
}

/// A search hit for the ⌘K palette, with its context line and when it last
/// changed.
#[derive(Debug, Clone, Serialize)]
pub struct PaletteHit {
    #[serde(flatten)]
    pub hit: Hit,
    /// `page` or `artifact`.
    #[serde(rename = "Group")]
    pub group: String,
    #[serde(rename = "Detail")]
    pub detail: String,
    #[serde(rename = "UpdatedAt")]
    pub updated_at: DateTime<Utc>,
}

/// `search` for people typing: partial words and typos in titles match too,
/// and so do a page's folder path and aliases; title matches score higher.
/// Pages and other artifacts are each capped at `per_kind`, so one can't
/// crowd the other out, and the counts hold how many of each matched before
/// the cap. `groups` narrows to some of "page" and "artifact"; empty means both.
pub async fn search_palette(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    groups: &[String],
    per_kind: i32,
) -> Result<(Vec<PaletteHit>, HashMap<String, i64>), AppError> {
    let want = |g: &str| groups.is_empty() || groups.iter().any(|x| x == g);
    let mut hits: Vec<PaletteHit> = Vec::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    if want("page") || want("artifact") {
        let types: Option<Vec<String>> = (!want("artifact")).then(|| vec!["note".to_owned()]);
        let rows = search_knowledge_artifacts(
            conn,
            text,
            true,
            ws,
            types.as_deref(),
            per_kind,
            2 * per_kind,
        )
        .await?;
        for r in rows {
            let (mut group, mut detail) = ("artifact", String::new());
            if r.r#type == "note" {
                group = "page";
                if let Some(p) = &r.path
                    && let Some(i) = p.rfind('/')
                    && i > 0
                {
                    detail = p[..i].to_owned();
                }
            }
            if !want(group) {
                continue;
            }
            counts.insert(group.to_owned(), i64::from(r.total));
            hits.push(PaletteHit {
                hit: Hit {
                    target: row_target(&r),
                    snippet: r.snippet.clone(),
                    score: r.score,
                },
                group: group.to_owned(),
                detail,
                updated_at: r.updated_at,
            });
        }
    }
    hits.sort_by(|a, b| b.hit.score.total_cmp(&a.hit.score));
    Ok((hits, counts))
}

async fn search_inner(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
    kinds: &[String],
    limit: i64,
    fuzzy: bool,
) -> Result<Vec<Hit>, AppError> {
    let limit = if limit <= 0 || limit > 50 { 10 } else { limit };
    let types: Vec<String> = kinds.iter().filter(|k| *k != "ticket").cloned().collect();
    let mut hits: Vec<Hit> = Vec::new();
    if kinds.is_empty() || !types.is_empty() {
        let tf = (!types.is_empty()).then_some(types.as_slice());
        let rows =
            search_knowledge_artifacts(conn, text, fuzzy, ws, tf, limit as i32, limit as i32)
                .await?;
        hits = rows
            .iter()
            .map(|r| Hit {
                target: row_target(r),
                snippet: r.snippet.clone(),
                score: r.score,
            })
            .collect();
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score)); // stable
    hits.truncate(limit as usize);
    Ok(hits)
}

/// Powers `[[` autocomplete.
pub async fn autocomplete(
    conn: &mut PgConnection,
    ws: Uuid,
    text: &str,
) -> Result<Vec<Target>, AppError> {
    let v = pageview::from();
    let rows: Vec<(String, Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT kind, id, label, sub FROM (
  SELECT 'note'::text AS kind, ar.id, ar.title AS label, ar.path AS sub, 0 AS sort, ar.updated_at AS at
    FROM artifacts ar WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ($3::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $1 AND ar.type = 'note' AND ar.current_version_id IS NOT NULL
      AND (ar.path ILIKE '%' || $4 || '%')
  UNION ALL
  SELECT ar.type, ar.id, CASE WHEN ar.type = 'adr' THEN 'ADR-' || lpad(ar.number::text, 3, '0') ELSE ar.title END,
         CASE WHEN ar.type = 'adr' THEN ar.title ELSE upper(ar.type) END, 1, ar.updated_at
    FROM artifacts ar WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ($3::boolean OR ar.audience <> 'agent') AND ar.workspace_id = $1 AND ar.type <> 'note' AND ar.current_version_id IS NOT NULL
      AND (ar.title ILIKE '%' || $4 || '%'
           OR (ar.type = 'adr' AND ('ADR-' || lpad(ar.number::text, 3, '0')) ILIKE '%' || $4 || '%'))
  UNION ALL
  SELECT 'agent', a.id, '@' || a.handle, a.name, 4, a.created_at
    FROM agents a WHERE a.workspace_id = $1 AND a.archived_at IS NULL AND (a.handle ILIKE $4 || '%' OR a.name ILIKE $4 || '%'
                                                 OR ('@' || a.handle) ILIKE $4 || '%')
) s
ORDER BY (lower(label) LIKE lower($4) || '%') DESC, sort, at DESC
LIMIT 12",
    )
    .bind(ws)
    .bind(v.user_id)
    .bind(v.include_agent)
    .bind(text)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|(kind, id, label, sub)| {
            let sub = sub.unwrap_or_default();
            let mut t = Target {
                id: Some(id),
                title: label.clone(),
                ..Target::default()
            };
            match kind.as_str() {
                "note" => {
                    t.kind = KIND_ARTIFACT.to_owned();
                    t.artifact_type = "note".to_owned();
                    t.href = note_href(&sub);
                    t.path = sub;
                }
                "agent" => {
                    t.kind = KIND_AGENT.to_owned();
                    t.href = format!("/agents/{}", label.get(1..).unwrap_or(""));
                    t.display_id = label;
                    t.title = sub;
                }
                _ => {
                    t.kind = KIND_ARTIFACT.to_owned();
                    t.href = format!("/artifacts/{id}");
                    if kind == "adr" {
                        t.display_id = label;
                        t.title = sub;
                    }
                    t.artifact_type = kind;
                }
            }
            t
        })
        .collect())
}

/// What to write inside `[[…]]` for a target.
pub fn link_text(t: &Target) -> String {
    if t.kind == KIND_ARTIFACT && t.artifact_type == "note" {
        return t.path.clone();
    }
    if !t.display_id.is_empty() {
        return t.display_id.clone();
    }
    t.title.clone()
}
