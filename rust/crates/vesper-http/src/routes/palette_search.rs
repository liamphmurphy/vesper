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
use sqlx::PgConnection;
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
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| ApiError::internal("acquire conn", e))?;
    let mut out = vesper_core::pageview::include_agents(
        include_agent,
        lexical(&mut conn, user.workspace_id, user.id, text, kind),
    )
    .await?;
    // Go returns before the semantic pass when a type other than chats is
    // asked for, or the query is too short for message search.
    if text.len() >= 3
        && matches!(kind, None | Some("chat"))
        && let Some(semantic) = state.semantic.as_deref()
    {
        fuse_semantic(
            semantic,
            user.workspace_id,
            user.id,
            text,
            kind,
            include_agent,
            &mut out,
        )
        .await;
    }
    Ok(json_response(StatusCode::OK, &out))
}

/// Pages and artifacts, then the person's other things by title, then chat
/// messages: everything but the semantic pass.
async fn lexical(
    conn: &mut PgConnection,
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
    let mut out = SearchResponse::default();

    if matches!(kind, None | Some("page" | "artifact")) {
        let groups: Vec<String> = kind.map(|k| vec![k.to_owned()]).unwrap_or_default();
        let (hits, counts) =
            vesper_knowledge::wiki::graph::search_palette(conn, ws, text, &groups, per_kind)
                .await
                .map_err(|e| ApiError::internal("search palette pages", e))?;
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
    if !matches!(kind, Some("ticket" | "page" | "artifact")) {
        let rows = search_attention_targets(&mut *conn, ws, user, text, kind, per_kind).await?;
        for t in rows {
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
    }

    // Message text is the costliest search, so it waits for a real word.
    if text.len() < 3 || kind.is_some_and(|k| k != "chat") {
        return Ok(out);
    }
    let messages =
        vesper_runner::store::chat::search_chat_messages(&mut *conn, text, ws, user, per_kind)
            .await
            .map_err(|e| ApiError::internal("search chat messages", e))?;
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
async fn search_attention_targets(
    conn: &mut PgConnection,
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
    .fetch_all(conn)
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

/// Blends on-device semantic matches into the lexical hits with Reciprocal
/// Rank Fusion (Go `fuseSemanticPaletteHits`): a hit both searches found is
/// boosted, and conceptual matches lexical search missed are added, at most
/// `per_kind` of each kind. A failing semantic search leaves the lexical
/// results as they are.
async fn fuse_semantic(
    semantic: &SemanticService,
    ws: Uuid,
    user: Uuid,
    query: &str,
    kind: Option<&str>,
    include_agent: bool,
    out: &mut SearchResponse,
) {
    let per_kind = if kind.is_some() {
        PER_KIND_ONE_TYPE
    } else {
        PER_KIND
    } as usize;
    let want = |k: &str| kind.is_none_or(|only| only == k);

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
    let mut merge = |k: &str, matches: Vec<Match>, build: &dyn Fn(Match, f64) -> SearchHit| {
        if matches.is_empty() {
            return;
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
            out.hits.push(build(m, boost));
            hit_idx.insert(key, out.hits.len() - 1);
            *out.counts.entry(k.to_owned()).or_default() += 1;
            added += 1;
        }
    };
    let hit = |kind: &str, m: Match, href: String, detail: String, score: f64| SearchHit {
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

    if want("page")
        && let Ok(matches) = semantic
            .search_pages(ws, Some(user), include_agent, None, query, per_kind)
            .await
    {
        merge("page", matches, &|m, score| {
            let detail = m
                .path
                .rfind('/')
                .filter(|&i| i > 0)
                .map(|i| m.path[..i].to_owned())
                .unwrap_or_default();
            let path = m.path.clone();
            let mut h = hit("artifact", m, String::new(), detail, score);
            h.target.href = format!("/knowledge/{}", h.target.id.unwrap_or_default());
            h.target.artifact_type = "note".to_owned();
            h.target.path = path;
            h
        });
    }
    if want("memory") {
        let owner = Owner {
            workspace_id: ws,
            user_id: user,
            scope: Scope::All,
            ..Owner::default()
        };
        if let Ok(matches) = semantic
            .search_memories(&owner, "", None, query, per_kind)
            .await
        {
            merge("memory", matches, &|m, score| {
                let href = format!("/settings/memory?focus={}", m.id);
                let detail = m.memory_type.clone();
                hit("memory", m, href, detail, score)
            });
        }
    }
    if want("chat")
        && let Ok(matches) = semantic.search_chats(ws, user, None, query, per_kind).await
    {
        merge("chat", matches, &|m, score| {
            let href = format!("/chat/{}", m.id);
            hit("chat", m, href, "Related chat".to_owned(), score)
        });
    }
    if want("library")
        && let Ok(matches) = semantic.search_library(ws, user, query, per_kind).await
    {
        merge("library", matches, &|m, score| {
            let href = format!("/library?item={}", m.id);
            let detail = non_empty(m.path.clone()).unwrap_or_else(|| "Library".to_owned());
            hit("library", m, href, detail, score)
        });
    }
    use vesper_knowledge::semantic::fabric::{
        KIND_ANNOTATION, KIND_CALENDAR, KIND_MAIL, KIND_RECORDING, KIND_SHEET,
    };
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
        let Ok(matches) = semantic
            .search_workspace(WorkspaceSearchQuery {
                workspace_id: ws,
                user_id: user,
                query: query.to_owned(),
                kinds: vec![fk.to_owned()],
                include_agent,
                limit: per_kind,
                ..WorkspaceSearchQuery::default()
            })
            .await
        else {
            continue;
        };
        merge(fk, matches, &|m, score| {
            let href = format!("{prefix}{}", m.id);
            let detail = non_empty(m.path.clone()).unwrap_or_else(|| label.to_owned());
            hit(fk, m, href, detail, score)
        });
    }
}
