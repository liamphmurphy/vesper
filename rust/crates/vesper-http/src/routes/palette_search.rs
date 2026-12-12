//! `GET /api/v1/search`: the ⌘K palette's search across pages, artifacts and
//! the person's own chats, messages, personas, workflows, memories, Library,
//! spaces, courses, scheduled tasks and canvases. Port of Go
//! `Server.Search` (`httpapi/attention.go`), whose `{hits, counts}` body the
//! native palette decodes as the OpenAPI `search` response.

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
/// Each type is capped so a common one can't push the rest out of the
/// palette; asking for one type lifts the cap so its chip can list them all.
const PER_KIND: i32 = 8;
const PER_KIND_ONE_TYPE: i32 = 50;
/// Below title matches: a word somewhere in a conversation is weak evidence.
const MESSAGE_HIT_SCORE: f64 = 0.05;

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
    // The semantic pass doesn't depend on the lexical hits until they are
    // fused, so both run at once and a keystroke waits for the slower one
    // rather than the sum. Go skips the semantic pass when a type other than
    // chats is asked for, or the query is too short for message search.
    let semantic = state
        .semantic
        .as_deref()
        .filter(|_| text.len() >= 3 && matches!(kind, None | Some("chat")));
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

/// Pages and artifacts, then the person's other things by title, then chat
/// messages: everything but the semantic pass. The three searches are
/// independent, so each runs on its own pooled connection at the same time.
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
    let targets = async {
        if matches!(kind, Some("ticket" | "page" | "artifact")) {
            return Ok(Vec::new());
        }
        search_attention_targets(pool, ws, user, text, kind, per_kind).await
    };
    // Message text is the costliest search, so it waits for a real word.
    let messages = async {
        if text.len() < 3 || kind.is_some_and(|k| k != "chat") {
            return Ok(Vec::new());
        }
        vesper_runner::store::chat::search_chat_messages(pool, text, ws, user, per_kind)
            .await
            .map_err(|e| ApiError::internal("search chat messages", e))
    };
    let (pages, targets, messages) = tokio::try_join!(pages, targets, messages)?;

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

    // Chats matched by title, so a chat whose messages also match is counted once.
    let mut titled: HashSet<Uuid> = HashSet::new();
    for t in targets {
        if t.kind == "chat" {
            titled.insert(t.id);
        }
        out.counts.insert(t.kind.clone(), i64::from(t.total));
        out.hits.push(SearchHit {
            target: Target {
                kind: t.kind,
                id: Some(t.id),
                title: t.title,
                href: t.href,
                status: t.status,
                ..Target::default()
            },
            snippet: String::new(),
            score: t.score,
            detail: non_empty(t.detail),
            updated_at: Some(t.at),
        });
    }

    for m in messages {
        if m.archived {
            continue;
        }
        let author = if m.role == "user" {
            "You".to_owned()
        } else {
            m.persona_name.unwrap_or_else(|| "Assistant".to_owned())
        };
        if titled.insert(m.session_id) {
            *out.counts.entry("chat".to_owned()).or_default() += 1;
        }
        // The chat is the target and the message its anchor, so the palette
        // can list a chat's matching messages under it.
        out.hits.push(SearchHit {
            target: Target {
                kind: "chat".to_owned(),
                id: Some(m.session_id),
                anchor: m.id.to_string(),
                title: m.chat_title,
                href: format!("/chat/{}?message={}", m.session_id, m.id),
                ..Target::default()
            },
            snippet: m.snippet.replace('\u{e000}', "«").replace('\u{e001}', "»"),
            score: MESSAGE_HIT_SCORE,
            detail: Some(author),
            updated_at: Some(m.created_at),
        });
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
    score: f64,
    total: i32,
}

/// Go `SearchAttentionTargets` (`attention.sql`): best matches first, at most
/// `per_kind` of each kind so many chats or agents can't crowd the rest out;
/// `total` is how many of that kind matched before the cut. Partial words and
/// typos match through trigrams. `detail` is the hit's context line (a chat's
/// persona, a canvas's chat) and `at` when it last changed. Everything but
/// agents is private to the person.
async fn search_attention_targets<'e>(
    db: impl PgExecutor<'e>,
    ws: Uuid,
    user: Uuid,
    text: &str,
    only_kind: Option<&str>,
    per_kind: i32,
) -> Result<Vec<AttentionTarget>, ApiError> {
    sqlx::query_as::<_, AttentionTarget>(
        r#"WITH needle AS (SELECT lower(replace($1::text,'@','')) AS q)
SELECT kind,id,title,href,status,detail,at,score::float8 AS score,total::int AS total FROM (
SELECT *, row_number() OVER (PARTITION BY kind ORDER BY score DESC,id DESC) AS n, count(*) OVER (PARTITION BY kind) AS total FROM (
SELECT c.*, greatest(word_similarity(needle.q,lower(c.haystack)),similarity(needle.q,lower(c.haystack))) AS score
FROM needle CROSS JOIN LATERAL (
 SELECT 'agent'::text AS kind,a.id,a.name AS title,('/agents/'||a.handle)::text AS href,''::text AS status,('@'||a.handle)::text AS detail,a.updated_at::timestamptz AS at,(a.name||' '||a.handle)::text AS haystack
 FROM agents a WHERE a.workspace_id=$2 AND a.archived_at IS NULL
 UNION ALL
 SELECT 'chat',c.id,c.title,'/chat/'||c.id,'',coalesce(pe.name,''),coalesce(c.last_message_at,c.updated_at),c.title
 FROM chat_sessions c LEFT JOIN personas pe ON pe.id=c.persona_id
 WHERE c.workspace_id=$2 AND c.created_by=$3 AND NOT c.archived AND NOT c.hidden
 AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id=c.space_id AND sp.app IS NOT NULL)
 UNION ALL
 SELECT 'workflow',w.id,w.name,'/workflows/'||w.id,'','',w.updated_at,w.name
 FROM workflows w WHERE w.workspace_id=$2 AND w.user_id=$3
 UNION ALL
 SELECT 'persona',pe.id,pe.name,'/settings?section=personas&persona='||pe.id,'','',pe.updated_at,pe.name
 FROM personas pe WHERE pe.workspace_id=$2 AND pe.user_id=$3
 UNION ALL
 SELECT 'memory',m.id,m.title,'/settings?section=memory&id='||m.id,'',m.summary,m.updated_at,m.title||' '||m.summary
 FROM memories m WHERE m.workspace_id=$2 AND m.user_id=$3 AND m.superseded_by IS NULL
 UNION ALL
 SELECT 'library',l.id,l.title,'/library?tab='||CASE l.kind WHEN 'audio' THEN 'audio' ELSE l.kind||'s' END||'&item='||l.id,'',l.kind,l.created_at,l.title
 FROM library_items l WHERE l.workspace_id=$2 AND l.user_id=$3
 UNION ALL
 SELECT 'space',sp.id,sp.name,'/spaces/'||sp.id,'','',sp.updated_at,sp.name
 FROM chat_spaces sp
 WHERE sp.workspace_id=$2 AND sp.user_id=$3 AND sp.app IS NULL
 UNION ALL
 SELECT 'course',lc.id,lc.topic,'/learn/'||lc.id,lc.state,lc.goal,coalesce(lc.ready_at,lc.created_at),lc.topic
 FROM learning_courses lc WHERE lc.workspace_id=$2 AND lc.user_id=$3
 UNION ALL
 SELECT 'scheduled',st.id,st.name,coalesce('/chat/'||st.chat_id,'/scheduled'),'',st.frequency,st.updated_at,st.name
 FROM scheduled_tasks st WHERE st.workspace_id=$2 AND st.user_id=$3
 UNION ALL
 -- Text and SVG canvases live in their chat; decks and designs are pages already.
 SELECT 'canvas',cv.id,cv.title,'/chat/'||cv.session_id||'?canvas='||cv.id||'&canvas_view=full','',coalesce(nullif(c.title,''),'Untitled chat'),cv.updated_at,cv.title
 FROM chat_canvases cv JOIN chat_sessions c ON c.id=cv.session_id
 WHERE c.workspace_id=$2 AND c.created_by=$3 AND NOT c.archived AND NOT c.hidden AND cv.kind IN ('text','svg')
) c
WHERE ($4::text IS NULL OR c.kind=$4)
AND (lower(c.haystack) LIKE '%'||needle.q||'%' OR word_similarity(needle.q,lower(c.haystack))>=0.3)
) matches
) results WHERE n<=$5::int ORDER BY score DESC,kind,title,id LIMIT $6"#,
    )
    .bind(text)
    .bind(ws)
    .bind(user)
    .bind(only_kind)
    .bind(per_kind)
    .bind(5 * per_kind)
    .fetch_all(db)
    .await
    .map_err(|e| ApiError::internal("search attention targets", e))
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
