//! `GET /api/v1/search`: the ⌘K palette's search across pages, artifacts and
//! the person's own chats, messages, personas, workflows, memories, Library,
//! spaces, courses, scheduled tasks and canvases, as the `{hits, counts}`
//! body the native palette decodes (the OpenAPI `search` response).
//!
//! Keyword matching is the unified search index (`vesper-search`): prefix on
//! the word being typed, one typo tolerated, one ranking across types. Every
//! hit is re-checked against Postgres before it is returned. The semantic
//! pass blends in on-device matches unless `semantic=false`.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;
use vesper_knowledge::links::Target;
use vesper_knowledge::memory::{Owner, Scope};
use vesper_knowledge::semantic::rrf::{DEFAULT_RRF_K, RankedId, fuse_rrf};
use vesper_knowledge::semantic::{Match, Service as SemanticService, WorkspaceSearchQuery};
use vesper_proto::error::ErrorCode;
use vesper_search::{Kind, SearchRequest, SearchResults};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

/// OpenAPI `SearchType`: the palette types `kind` may narrow to.
const SEARCH_TYPES: &[&str] = &[
    "ticket",
    "page",
    "artifact",
    "chat",
    "agent",
    "epic",
    "run",
    "workflow",
    "persona",
    "memory",
    "library",
    "space",
    "course",
    "scheduled",
    "canvas",
];

const MAX_QUERY_LEN: usize = 500;
/// Each type is capped for display so a common one can't push the rest out
/// of the palette; asking for one type lifts the cap so its chip can list
/// them all. Ranking itself is one formula across types.
const PER_KIND: i32 = 8;
const PER_KIND_ONE_TYPE: i32 = 50;

#[derive(Debug, Serialize)]
struct SearchHit {
    target: Target,
    snippet: String,
    score: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Serialize)]
struct SearchResponse {
    hits: Vec<SearchHit>,
    counts: BTreeMap<String, i64>,
}

fn invalid(field: &str, msg: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        ErrorCode::Invalid,
        format!("{field}: {msg}"),
    )
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

pub(super) async fn search(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let text = q.get("q").map(|s| s.trim()).unwrap_or("");
    if text.is_empty() {
        return Ok(json_response(StatusCode::OK, &SearchResponse::default()));
    }
    if text.len() > MAX_QUERY_LEN {
        return Err(invalid("q", "query too long"));
    }
    let kind = match q.get("kind").map(String::as_str) {
        None | Some("") => None,
        Some(k) if SEARCH_TYPES.contains(&k) => Some(k),
        Some(_) => return Err(invalid("kind", "unknown type")),
    };
    let include_agent = q.get("include_agent").is_some_and(|v| v == "true");
    // `semantic=false` returns keyword hits alone, so the palette can show
    // them at once and ask again for the slower semantic blend.
    let want_semantic = q.get("semantic").is_none_or(|v| v != "false");
    // The semantic pass doesn't depend on the lexical hits until they are
    // fused, so both run at once and a keystroke waits for the slower one
    // rather than the sum. Go skips the semantic pass when a type other than
    // chats is asked for, or the query is too short for message search.
    let semantic = state
        .semantic
        .as_deref()
        .filter(|_| want_semantic && text.len() >= 3 && matches!(kind, None | Some("chat")));
    let (lexical, semantic) = tokio::join!(
        vesper_core::pageview::include_agents(
            include_agent,
            lexical(&state.pool, user.workspace_id, user.id, text, kind),
        ),
        async {
            match semantic {
                Some(semantic) => {
                    semantic_matches(
                        semantic,
                        user.workspace_id,
                        user.id,
                        text,
                        kind,
                        include_agent,
                    )
                    .await
                }
                None => Vec::new(),
            }
        },
    );
    let mut out = lexical?;
    fuse_semantic(semantic, kind, &mut out);
    Ok(json_response(StatusCode::OK, &out))
}

/// The index kinds behind a palette type (pages and artifacts come from the
/// Knowledge search instead; a chat is found by title or by a message).
fn index_kinds(kind: Option<&str>) -> Vec<Kind> {
    match kind {
        None => vec![
            Kind::Chat,
            Kind::Message,
            Kind::Agent,
            Kind::Workflow,
            Kind::Persona,
            Kind::Memory,
            Kind::Library,
            Kind::Space,
            Kind::Course,
            Kind::Scheduled,
            Kind::Canvas,
        ],
        Some("chat") => vec![Kind::Chat, Kind::Message],
        Some(k) => Kind::parse(k)
            .filter(|k| !matches!(k, Kind::Artifact | Kind::Message))
            .into_iter()
            .collect(),
    }
}

/// Pages and artifacts (the Knowledge search), then everything else from the
/// search index in one ranking (BM25, title ×3, a small recency boost), each
/// hit re-checked against Postgres before it is returned.
async fn lexical(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    text: &str,
    kind: Option<&str>,
) -> Result<SearchResponse, ApiError> {
    let per_kind = if kind.is_some() {
        PER_KIND_ONE_TYPE
    } else {
        PER_KIND
    };
    let pages = async {
        if !matches!(kind, None | Some("page" | "artifact")) {
            return Ok(None);
        }
        let groups: Vec<String> = kind.map(|k| vec![k.to_owned()]).unwrap_or_default();
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire conn", e))?;
        vesper_knowledge::wiki::graph::search_palette(&mut conn, ws, text, &groups, per_kind)
            .await
            .map(Some)
            .map_err(|e| ApiError::internal("search palette pages", e))
    };
    let kinds = index_kinds(kind);
    let indexed = async {
        if kinds.is_empty() {
            return Ok(SearchResults::default());
        }
        let req = SearchRequest::new(ws, text)
            .kinds(kinds.iter().copied())
            .viewer(user)
            .limit(usize::try_from(per_kind).unwrap_or(8))
            .per_kind(true)
            .typing();
        vesper_search::search(pool, req)
            .await
            .map_err(|e| ApiError::internal("search index", e))
    };
    let (pages, indexed) = tokio::try_join!(pages, indexed)?;

    let mut out = SearchResponse::default();
    if let Some((hits, counts)) = pages {
        out.hits.extend(hits.into_iter().map(|h| SearchHit {
            target: h.hit.target,
            snippet: h.hit.snippet,
            score: h.hit.score,
            detail: non_empty(h.detail),
            updated_at: Some(h.updated_at),
        }));
        out.counts.extend(counts);
    }
    let checked = verify(pool, ws, user, &indexed.hits).await?;
    // Scores are BM25: scale them so the best keyword hit is 1.0, the range
    // page hits and the semantic fusion below work in.
    let top = indexed
        .hits
        .iter()
        .map(|h| h.score)
        .fold(0.0_f32, f32::max)
        .max(f32::EPSILON);

    let returned = |k: Kind| indexed.hits.iter().filter(|h| h.kind == k).count();
    let mut shown: HashMap<Kind, i64> = HashMap::new();
    // Chats matched by title, so a chat whose messages also match is counted once.
    let mut titled: HashSet<Uuid> = HashSet::new();
    let mut message_chats: HashSet<Uuid> = HashSet::new();
    for h in &indexed.hits {
        let key = (h.kind, h.id);
        let Some(found) = checked.get(&key) else {
            continue;
        };
        let score = f64::from(h.score / top);
        match found {
            Checked::Target(t) => {
                if h.kind == Kind::Chat {
                    titled.insert(h.id);
                }
                *shown.entry(h.kind).or_default() += 1;
                out.hits.push(SearchHit {
                    target: Target {
                        kind: t.kind.clone(),
                        id: Some(h.id),
                        title: t.title.clone(),
                        href: t.href.clone(),
                        status: t.status.clone(),
                        ..Target::default()
                    },
                    snippet: if h.title_match {
                        String::new()
                    } else {
                        h.snippet.clone()
                    },
                    score,
                    detail: non_empty(t.detail.clone()),
                    updated_at: Some(t.at),
                });
            }
            Checked::Message(m) => {
                message_chats.insert(m.session_id);
                let author = if m.role == "user" {
                    "You".to_owned()
                } else {
                    m.persona_name
                        .clone()
                        .unwrap_or_else(|| "Assistant".to_owned())
                };
                // The chat is the target and the message its anchor, so the
                // palette can list a chat's matching messages under it.
                out.hits.push(SearchHit {
                    target: Target {
                        kind: "chat".to_owned(),
                        id: Some(m.session_id),
                        anchor: h.id.to_string(),
                        title: m.chat_title.clone(),
                        href: format!("/chat/{}?message={}", m.session_id, h.id),
                        ..Target::default()
                    },
                    snippet: h.snippet.clone(),
                    score,
                    detail: Some(author),
                    updated_at: Some(m.created_at),
                });
            }
        }
    }
    // Counts: the index's count is "how many matched" before the cap, but it
    // can't see archived or hidden rows. When the cap wasn't reached every
    // match was checked, so the checked number is exact.
    for k in &kinds {
        if *k == Kind::Message {
            continue;
        }
        let indexed_count = indexed.counts.get(k.as_str()).copied().unwrap_or(0);
        let exact = returned(*k) < usize::try_from(per_kind).unwrap_or(8);
        let n = if exact {
            shown.get(k).copied().unwrap_or(0)
        } else {
            i64::try_from(indexed_count).unwrap_or(i64::MAX)
        };
        if n > 0 {
            out.counts.insert(k.as_str().to_owned(), n);
        }
    }
    let extra = message_chats.difference(&titled).count() as i64;
    if extra > 0 {
        *out.counts.entry("chat".to_owned()).or_default() += extra;
    }
    Ok(out)
}

/// A hit that passed its re-check, with what the palette shows for it.
enum Checked {
    Target(AttentionTarget),
    Message(CheckedMessage),
}

#[derive(Debug, sqlx::FromRow)]
struct CheckedMessage {
    id: Uuid,
    session_id: Uuid,
    role: String,
    created_at: DateTime<Utc>,
    chat_title: String,
    persona_name: Option<String>,
}

/// Re-checks index hits against Postgres by primary key, under the same
/// rules the palette always had: everything but agents is the person's own;
/// archived, hidden and temporary chats (and chats in app Spaces) are left
/// out, as are retired memories and archived agents. A hit the database no
/// longer agrees with is dropped, so a stale index entry never shows.
async fn verify(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    hits: &[vesper_search::Hit],
) -> Result<HashMap<(Kind, Uuid), Checked>, ApiError> {
    let mut by_kind: BTreeMap<Kind, Vec<Uuid>> = BTreeMap::new();
    for h in hits {
        by_kind.entry(h.kind).or_default().push(h.id);
    }
    let mut out = HashMap::new();
    if let Some(ids) = by_kind.remove(&Kind::Message) {
        let rows = sqlx::query_as::<_, CheckedMessage>(
            "SELECT m.id, m.session_id, m.role, m.created_at, c.title AS chat_title, p.name AS persona_name
             FROM chat_messages m
             JOIN chat_sessions c ON c.id = m.session_id
             LEFT JOIN personas p ON p.id = COALESCE(m.persona_id, c.persona_id)
             WHERE m.id = ANY($3) AND m.role IN ('user', 'assistant')
               AND c.workspace_id = $1 AND c.created_by = $2
               AND NOT c.archived AND NOT c.hidden AND NOT c.temporary
               AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id = c.space_id AND sp.app IS NOT NULL)",
        )
        .bind(ws)
        .bind(user)
        .bind(&ids)
        .fetch_all(pool)
        .await
        .map_err(|e| ApiError::internal("check message hits", e))?;
        for r in rows {
            out.insert((Kind::Message, r.id), Checked::Message(r));
        }
    }
    if by_kind.is_empty() {
        return Ok(out);
    }
    let ids: Vec<Uuid> = by_kind.values().flatten().copied().collect();
    for t in attention_targets(pool, ws, user, &ids).await? {
        if let Some(k) = Kind::parse(&t.kind) {
            out.insert((k, t.id), Checked::Target(t));
        }
    }
    Ok(out)
}

#[derive(Debug, sqlx::FromRow)]
struct AttentionTarget {
    kind: String,
    id: Uuid,
    title: String,
    href: String,
    status: String,
    detail: String,
    at: DateTime<Utc>,
}

/// The palette rows for `ids` among the person's things (Go
/// `SearchAttentionTargets`' shapes): `detail` is the hit's context line (a
/// chat's persona, a canvas's chat) and `at` when it last changed.
/// Everything but agents is private to the person.
async fn attention_targets<'e>(
    db: impl PgExecutor<'e>,
    ws: Uuid,
    user: Uuid,
    ids: &[Uuid],
) -> Result<Vec<AttentionTarget>, ApiError> {
    sqlx::query_as::<_, AttentionTarget>(
        r#"SELECT kind,id,title,href,status,detail,at FROM (
 SELECT 'agent'::text AS kind,a.id,a.name AS title,('/agents/'||a.handle)::text AS href,''::text AS status,('@'||a.handle)::text AS detail,a.updated_at::timestamptz AS at
 FROM agents a WHERE a.workspace_id=$1 AND a.archived_at IS NULL AND a.id=ANY($3)
 UNION ALL
 SELECT 'chat',c.id,c.title,'/chat/'||c.id,'',coalesce(pe.name,''),coalesce(c.last_message_at,c.updated_at)
 FROM chat_sessions c LEFT JOIN personas pe ON pe.id=c.persona_id
 WHERE c.workspace_id=$1 AND c.created_by=$2 AND NOT c.archived AND NOT c.hidden AND NOT c.temporary AND c.id=ANY($3)
 AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id=c.space_id AND sp.app IS NOT NULL)
 UNION ALL
 SELECT 'workflow',w.id,w.name,'/workflows/'||w.id,'','',w.updated_at
 FROM workflows w WHERE w.workspace_id=$1 AND w.user_id=$2 AND w.id=ANY($3)
 UNION ALL
 SELECT 'persona',pe.id,pe.name,'/settings?section=personas&persona='||pe.id,'','',pe.updated_at
 FROM personas pe WHERE pe.workspace_id=$1 AND pe.user_id=$2 AND pe.id=ANY($3)
 UNION ALL
 SELECT 'memory',m.id,m.title,'/settings?section=memory&id='||m.id,'',m.summary,m.updated_at
 FROM memories m WHERE m.workspace_id=$1 AND m.user_id=$2 AND m.superseded_by IS NULL AND m.id=ANY($3)
 UNION ALL
 SELECT 'library',l.id,l.title,'/library?tab='||CASE l.kind WHEN 'audio' THEN 'audio' ELSE l.kind||'s' END||'&item='||l.id,'',l.kind,l.created_at
 FROM library_items l WHERE l.workspace_id=$1 AND l.user_id=$2 AND l.id=ANY($3)
 UNION ALL
 SELECT 'space',sp.id,sp.name,'/spaces/'||sp.id,'','',sp.updated_at
 FROM chat_spaces sp WHERE sp.workspace_id=$1 AND sp.user_id=$2 AND sp.app IS NULL AND sp.id=ANY($3)
 UNION ALL
 SELECT 'course',lc.id,lc.topic,'/learn/'||lc.id,lc.state,lc.goal,coalesce(lc.ready_at,lc.created_at)
 FROM learning_courses lc WHERE lc.workspace_id=$1 AND lc.user_id=$2 AND lc.id=ANY($3)
 UNION ALL
 SELECT 'scheduled',st.id,st.name,coalesce('/chat/'||st.chat_id,'/scheduled'),'',st.frequency,st.updated_at
 FROM scheduled_tasks st WHERE st.workspace_id=$1 AND st.user_id=$2 AND st.id=ANY($3)
 UNION ALL
 -- Text and SVG canvases live in their chat; decks and designs are pages already.
 SELECT 'canvas',cv.id,cv.title,'/chat/'||cv.session_id||'?canvas='||cv.id||'&canvas_view=full','',coalesce(nullif(c.title,''),'Untitled chat'),cv.updated_at
 FROM chat_canvases cv JOIN chat_sessions c ON c.id=cv.session_id
 WHERE c.workspace_id=$1 AND c.created_by=$2 AND NOT c.archived AND NOT c.hidden AND cv.kind IN ('text','svg') AND cv.id=ANY($3)
) t"#,
    )
    .bind(ws)
    .bind(user)
    .bind(ids)
    .fetch_all(db)
    .await
    .map_err(|e| ApiError::internal("check palette hits", e))
}

/// The palette kind a hit is fused under: notes are pages.
fn fuse_kind(t: &Target) -> &str {
    if t.kind == "artifact" && t.artifact_type == "note" {
        "page"
    } else {
        &t.kind
    }
}

/// One semantic source's matches, fused under `kind`.
struct SemanticMatches {
    kind: &'static str,
    source: SemanticSource,
    matches: Vec<Match>,
}

/// How a semantic match becomes a palette hit.
#[derive(Clone, Copy)]
enum SemanticSource {
    Page,
    Memory,
    Chat,
    Library,
    Fabric {
        prefix: &'static str,
        label: &'static str,
    },
}

/// Runs every on-device semantic search the palette wants at once. They all
/// embed the same text, which the semantic service embeds once and shares,
/// so the cost is one embed plus parallel vector scans instead of nine
/// embeds in a row. A failing source is left out, as Go did.
async fn semantic_matches(
    semantic: &SemanticService,
    ws: Uuid,
    user: Uuid,
    query: &str,
    kind: Option<&str>,
    include_agent: bool,
) -> Vec<SemanticMatches> {
    use futures_util::future::{BoxFuture, FutureExt, join_all};
    use vesper_knowledge::semantic::fabric::{
        KIND_ANNOTATION, KIND_CALENDAR, KIND_MAIL, KIND_RECORDING, KIND_SHEET,
    };
    type Search<'a> = BoxFuture<'a, Option<SemanticMatches>>;

    let per_kind = if kind.is_some() {
        PER_KIND_ONE_TYPE
    } else {
        PER_KIND
    } as usize;
    let want = |k: &str| kind.is_none_or(|only| only == k);
    let found = |kind: &'static str, source: SemanticSource| {
        move |r: Result<Vec<Match>, _>| {
            r.ok().map(|matches| SemanticMatches {
                kind,
                source,
                matches,
            })
        }
    };

    let mut searches: Vec<Search<'_>> = Vec::new();
    if want("page") {
        searches.push(
            semantic
                .search_pages(ws, Some(user), include_agent, None, query, per_kind)
                .map(found("page", SemanticSource::Page))
                .boxed(),
        );
    }
    if want("memory") {
        let owner = Owner {
            workspace_id: ws,
            user_id: user,
            scope: Scope::All,
            ..Owner::default()
        };
        searches.push(
            async move {
                found("memory", SemanticSource::Memory)(
                    semantic
                        .search_memories(&owner, "", None, query, per_kind)
                        .await,
                )
            }
            .boxed(),
        );
    }
    if want("chat") {
        searches.push(
            semantic
                .search_chats(ws, user, None, query, per_kind)
                .map(found("chat", SemanticSource::Chat))
                .boxed(),
        );
    }
    if want("library") {
        searches.push(
            semantic
                .search_library(ws, user, query, per_kind)
                .map(found("library", SemanticSource::Library))
                .boxed(),
        );
    }
    for (fk, prefix, label) in [
        (KIND_RECORDING, "/recorder?id=", "Recording"),
        (KIND_MAIL, "/mail?log=", "Mail"),
        (KIND_CALENDAR, "/calendar?event=", "Calendar"),
        (KIND_ANNOTATION, "/library?annotation=", "Highlight"),
        (KIND_SHEET, "/sheets/", "Sheet"),
    ] {
        if !want(fk) {
            continue;
        }
        searches.push(
            semantic
                .search_workspace(WorkspaceSearchQuery {
                    workspace_id: ws,
                    user_id: user,
                    query: query.to_owned(),
                    kinds: vec![fk.to_owned()],
                    include_agent,
                    limit: per_kind,
                    ..WorkspaceSearchQuery::default()
                })
                .map(found(fk, SemanticSource::Fabric { prefix, label }))
                .boxed(),
        );
    }
    // `join_all` keeps input order, so fusion order (and with it the order of
    // equally scored hits) matches the old sequential pass.
    join_all(searches).await.into_iter().flatten().collect()
}

/// Blends on-device semantic matches into the lexical hits with Reciprocal
/// Rank Fusion (Go `fuseSemanticPaletteHits`): a hit both searches found is
/// boosted, and conceptual matches lexical search missed are added, at most
/// `per_kind` of each kind.
fn fuse_semantic(semantic: Vec<SemanticMatches>, kind: Option<&str>, out: &mut SearchResponse) {
    let per_kind = if kind.is_some() {
        PER_KIND_ONE_TYPE
    } else {
        PER_KIND
    } as usize;

    // Message hits (with an anchor) are left out so a chat matched by title
    // is the one boosted.
    let mut hit_idx: HashMap<String, usize> = HashMap::new();
    let mut lex_by_kind: HashMap<String, Vec<RankedId>> = HashMap::new();
    for (i, h) in out.hits.iter().enumerate() {
        let Some(id) = h.target.id else { continue };
        if !h.target.anchor.is_empty() {
            continue;
        }
        let k = fuse_kind(&h.target);
        let key = format!("{k}:{id}");
        if let std::collections::hash_map::Entry::Vacant(slot) = hit_idx.entry(key) {
            slot.insert(i);
            lex_by_kind
                .entry(k.to_owned())
                .or_default()
                .push(RankedId { id, score: h.score });
        }
    }
    for SemanticMatches {
        kind: k,
        source,
        matches,
    } in semantic
    {
        if matches.is_empty() {
            continue;
        }
        let ranked: Vec<RankedId> = matches
            .iter()
            .map(|m| RankedId {
                id: m.id,
                score: m.score,
            })
            .collect();
        let mut by_id: HashMap<Uuid, Match> = matches.into_iter().map(|m| (m.id, m)).collect();
        let lexical = lex_by_kind.get(k).map(Vec::as_slice).unwrap_or_default();
        let mut added = 0;
        for f in fuse_rrf(lexical, &ranked, DEFAULT_RRF_K) {
            let key = format!("{k}:{}", f.id);
            // Scale the RRF score (~0.015–0.033) into the palette's
            // [0.1..1.2] range so dual hits rise cleanly.
            let boost = f.fused_score * 30.0;
            if let Some(&idx) = hit_idx.get(&key) {
                if f.semantic_rank > 0 {
                    out.hits[idx].score += boost * 0.35;
                }
                continue;
            }
            if added >= per_kind {
                continue;
            }
            let Some(m) = by_id.remove(&f.id) else {
                continue;
            };
            out.hits.push(semantic_hit(k, source, m, boost));
            hit_idx.insert(key, out.hits.len() - 1);
            *out.counts.entry(k.to_owned()).or_default() += 1;
            added += 1;
        }
    }
}

/// The palette hit for a semantic match lexical search didn't find.
fn semantic_hit(kind: &str, source: SemanticSource, m: Match, score: f64) -> SearchHit {
    let hit = |kind: &str, m: Match, href: String, detail: String| SearchHit {
        target: Target {
            kind: kind.to_owned(),
            id: Some(m.id),
            title: m.title,
            href,
            ..Target::default()
        },
        snippet: m.snippet,
        score,
        detail: non_empty(detail),
        updated_at: Some(m.source_updated),
    };
    match source {
        SemanticSource::Page => {
            let detail = m
                .path
                .rfind('/')
                .filter(|&i| i > 0)
                .map(|i| m.path[..i].to_owned())
                .unwrap_or_default();
            let path = m.path.clone();
            let mut h = hit("artifact", m, String::new(), detail);
            h.target.href = format!("/knowledge/{}", h.target.id.unwrap_or_default());
            h.target.artifact_type = "note".to_owned();
            h.target.path = path;
            h
        }
        SemanticSource::Memory => {
            let href = format!("/settings/memory?focus={}", m.id);
            let detail = m.memory_type.clone();
            hit("memory", m, href, detail)
        }
        SemanticSource::Chat => {
            let href = format!("/chat/{}", m.id);
            hit("chat", m, href, "Related chat".to_owned())
        }
        SemanticSource::Library => {
            let href = format!("/library?item={}", m.id);
            let detail = non_empty(m.path.clone()).unwrap_or_else(|| "Library".to_owned());
            hit("library", m, href, detail)
        }
        SemanticSource::Fabric { prefix, label } => {
            let href = format!("{prefix}{}", m.id);
            let detail = non_empty(m.path.clone()).unwrap_or_else(|| label.to_owned());
            hit(kind, m, href, detail)
        }
    }
}
