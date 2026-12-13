//! What the index holds: one [`Kind`] per searchable table, and the SQL that
//! turns its current rows into [`Doc`]s.
//!
//! A loader only shapes text and the coarse filters the index applies before
//! ranking (workspace, owner, a few tags). Everything finer (archived,
//! hidden, app Spaces, persona rules, the viewer's audience) stays in each
//! search site's own SQL, which re-checks the ranked ids against Postgres, so
//! a stale index entry can narrow or widen the candidates but never what a
//! caller returns.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

/// Bodies are capped like the old `tsvector` indexes: a very long reply or
/// transcript is still found by its first 200k characters.
pub const MAX_BODY_CHARS: usize = 200_000;

/// `owner_id` of something everyone in the workspace may see.
pub const SHARED_OWNER: &str = "*";
/// `owner_id` of a private artifact without an owner: nobody may see it.
pub const NOBODY: &str = "-";

/// A searchable source. The string form is the outbox `kind` and the index's
/// `kind` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// A chat message (user or assistant text only; never run transcripts or
    /// tool output). `parent_id` is its chat.
    Message,
    Chat,
    /// Every artifact type, Knowledge notes included; the `type:` tag tells
    /// them apart.
    Artifact,
    Memory,
    Recording,
    /// A cached mail message; `parent_id` is its thread key.
    Mail,
    Library,
    /// A text or SVG canvas; `parent_id` is its chat.
    Canvas,
    Space,
    Persona,
    Workflow,
    Course,
    Scheduled,
    Agent,
}

impl Kind {
    pub const ALL: [Kind; 14] = [
        Kind::Message,
        Kind::Chat,
        Kind::Artifact,
        Kind::Memory,
        Kind::Recording,
        Kind::Mail,
        Kind::Library,
        Kind::Canvas,
        Kind::Space,
        Kind::Persona,
        Kind::Workflow,
        Kind::Course,
        Kind::Scheduled,
        Kind::Agent,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Message => "message",
            Kind::Chat => "chat",
            Kind::Artifact => "artifact",
            Kind::Memory => "memory",
            Kind::Recording => "recording",
            Kind::Mail => "mail",
            Kind::Library => "library",
            Kind::Canvas => "canvas",
            Kind::Space => "space",
            Kind::Persona => "persona",
            Kind::Workflow => "workflow",
            Kind::Course => "course",
            Kind::Scheduled => "scheduled",
            Kind::Agent => "agent",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// The table whose rows this kind indexes; the outbox triggers live on it.
    pub fn table(self) -> &'static str {
        match self {
            Kind::Message => "chat_messages",
            Kind::Chat => "chat_sessions",
            Kind::Artifact => "artifacts",
            Kind::Memory => "memories",
            Kind::Recording => "meeting_recordings",
            Kind::Mail => "mail_messages",
            Kind::Library => "library_items",
            Kind::Canvas => "chat_canvases",
            Kind::Space => "chat_spaces",
            Kind::Persona => "personas",
            Kind::Workflow => "workflows",
            Kind::Course => "learning_courses",
            Kind::Scheduled => "scheduled_tasks",
            Kind::Agent => "agents",
        }
    }

    /// `SELECT` producing [`Doc`] columns for this kind. `$1` is an id list
    /// (NULL for every row), `$2` the id to page after and `$3` the page size.
    fn select(self) -> &'static str {
        match self {
            Kind::Message => {
                "SELECT m.id, m.session_id::text AS parent_id, c.workspace_id, c.created_by::text AS owner_id,
                    ARRAY['role:' || m.role] AS tags, ''::text AS title, left(m.body_md, 200000) AS body,
                    ''::text AS path, m.created_at AS updated_at
                 FROM chat_messages m JOIN chat_sessions c ON c.id = m.session_id
                 WHERE m.role IN ('user', 'assistant') AND NOT c.temporary
                   AND ($1::uuid[] IS NULL OR m.id = ANY($1)) AND m.id > $2
                 ORDER BY m.id LIMIT $3"
            }
            Kind::Chat => {
                "SELECT c.id, NULL::text AS parent_id, c.workspace_id, c.created_by::text AS owner_id,
                    ARRAY[]::text[] AS tags, c.title, ''::text AS body, ''::text AS path,
                    coalesce(c.last_message_at, c.updated_at) AS updated_at
                 FROM chat_sessions c
                 WHERE NOT c.temporary AND ($1::uuid[] IS NULL OR c.id = ANY($1)) AND c.id > $2
                 ORDER BY c.id LIMIT $3"
            }
            Kind::Artifact => {
                "SELECT a.id, NULL::text AS parent_id, a.workspace_id,
                    CASE WHEN a.audience = 'private' THEN coalesce(a.owner_user_id::text, '-') ELSE '*' END AS owner_id,
                    ARRAY['type:' || a.type, 'audience:' || a.audience] AS tags,
                    a.title, left(a.summary || E'\\n' || a.search_text, 200000) AS body,
                    concat_ws(' ', a.path, (SELECT string_agg(al.path, ' ') FROM artifact_aliases al WHERE al.artifact_id = a.id)) AS path,
                    a.updated_at
                 FROM artifacts a
                 WHERE a.current_version_id IS NOT NULL
                   AND ($1::uuid[] IS NULL OR a.id = ANY($1)) AND a.id > $2
                 ORDER BY a.id LIMIT $3"
            }
            Kind::Memory => {
                "SELECT m.id, NULL::text AS parent_id, m.workspace_id, m.user_id::text AS owner_id,
                    ARRAY['type:' || m.type] AS tags,
                    concat_ws(' ', m.title, array_to_string(m.tags, ' ')) AS title,
                    left(m.summary || E'\\n' || m.body, 200000) AS body, ''::text AS path, m.updated_at
                 FROM memories m
                 WHERE ($1::uuid[] IS NULL OR m.id = ANY($1)) AND m.id > $2
                 ORDER BY m.id LIMIT $3"
            }
            Kind::Recording => {
                "SELECT r.id, NULL::text AS parent_id, r.workspace_id, r.user_id::text AS owner_id,
                    ARRAY[]::text[] AS tags, r.title,
                    left(concat_ws(E'\\n', r.summary_md, r.notes_md, r.transcript_text), 200000) AS body,
                    ''::text AS path, r.updated_at
                 FROM meeting_recordings r
                 WHERE ($1::uuid[] IS NULL OR r.id = ANY($1)) AND r.id > $2
                 ORDER BY r.id LIMIT $3"
            }
            Kind::Mail => {
                "SELECT mm.id, mm.thread_key AS parent_id, mm.workspace_id, mm.user_id::text AS owner_id,
                    ARRAY['account:' || mm.account_id, 'folder:' || mm.folder] AS tags,
                    mm.subject AS title, concat_ws(' ', mm.from_name, mm.from_email, mm.snippet) AS body,
                    ''::text AS path, mm.date_utc AS updated_at
                 FROM mail_messages mm
                 WHERE ($1::uuid[] IS NULL OR mm.id = ANY($1)) AND mm.id > $2
                 ORDER BY mm.id LIMIT $3"
            }
            Kind::Library => {
                "SELECT l.id, NULL::text AS parent_id, l.workspace_id, l.user_id::text AS owner_id,
                    ARRAY['kind:' || l.kind] AS tags, concat_ws(' ', l.title, nullif(l.filename, l.title)) AS title,
                    left(concat_ws(E'\\n', l.summary, l.note, l.detail, l.site, l.url), 200000) AS body,
                    ''::text AS path, l.created_at AS updated_at
                 FROM library_items l
                 WHERE ($1::uuid[] IS NULL OR l.id = ANY($1)) AND l.id > $2
                 ORDER BY l.id LIMIT $3"
            }
            Kind::Canvas => {
                "SELECT cv.id, cv.session_id::text AS parent_id, c.workspace_id, c.created_by::text AS owner_id,
                    ARRAY['kind:' || cv.kind] AS tags, cv.title, ''::text AS body, ''::text AS path, cv.updated_at
                 FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
                 WHERE NOT c.temporary AND ($1::uuid[] IS NULL OR cv.id = ANY($1)) AND cv.id > $2
                 ORDER BY cv.id LIMIT $3"
            }
            Kind::Space => {
                "SELECT sp.id, NULL::text AS parent_id, sp.workspace_id, sp.user_id::text AS owner_id,
                    CASE WHEN sp.app IS NULL THEN ARRAY[]::text[] ELSE ARRAY['app'] END AS tags,
                    sp.name AS title, sp.description AS body, ''::text AS path, sp.updated_at
                 FROM chat_spaces sp
                 WHERE ($1::uuid[] IS NULL OR sp.id = ANY($1)) AND sp.id > $2
                 ORDER BY sp.id LIMIT $3"
            }
            Kind::Persona => {
                "SELECT p.id, NULL::text AS parent_id, p.workspace_id, p.user_id::text AS owner_id,
                    ARRAY[]::text[] AS tags, p.name AS title, ''::text AS body, ''::text AS path, p.updated_at
                 FROM personas p
                 WHERE ($1::uuid[] IS NULL OR p.id = ANY($1)) AND p.id > $2
                 ORDER BY p.id LIMIT $3"
            }
            Kind::Workflow => {
                "SELECT w.id, NULL::text AS parent_id, w.workspace_id, w.user_id::text AS owner_id,
                    ARRAY[]::text[] AS tags, w.name AS title, w.description AS body, ''::text AS path, w.updated_at
                 FROM workflows w
                 WHERE ($1::uuid[] IS NULL OR w.id = ANY($1)) AND w.id > $2
                 ORDER BY w.id LIMIT $3"
            }
            Kind::Course => {
                "SELECT lc.id, NULL::text AS parent_id, lc.workspace_id, lc.user_id::text AS owner_id,
                    ARRAY[]::text[] AS tags, lc.topic AS title, lc.goal AS body, ''::text AS path,
                    coalesce(lc.ready_at, lc.created_at) AS updated_at
                 FROM learning_courses lc
                 WHERE ($1::uuid[] IS NULL OR lc.id = ANY($1)) AND lc.id > $2
                 ORDER BY lc.id LIMIT $3"
            }
            Kind::Scheduled => {
                "SELECT st.id, NULL::text AS parent_id, st.workspace_id, st.user_id::text AS owner_id,
                    ARRAY[]::text[] AS tags, st.name AS title, left(st.instructions, 200000) AS body,
                    ''::text AS path, st.updated_at
                 FROM scheduled_tasks st
                 WHERE ($1::uuid[] IS NULL OR st.id = ANY($1)) AND st.id > $2
                 ORDER BY st.id LIMIT $3"
            }
            Kind::Agent => {
                "SELECT a.id, NULL::text AS parent_id, a.workspace_id, '*'::text AS owner_id,
                    ARRAY[]::text[] AS tags, concat_ws(' ', a.name, a.handle) AS title,
                    concat_ws(' ', a.role, a.specialty) AS body, ''::text AS path, a.updated_at
                 FROM agents a
                 WHERE ($1::uuid[] IS NULL OR a.id = ANY($1)) AND a.id > $2
                 ORDER BY a.id LIMIT $3"
            }
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One indexed document: a row's searchable text plus its coarse filters.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Doc {
    #[sqlx(skip)]
    pub kind: Option<Kind>,
    pub id: Uuid,
    pub parent_id: Option<String>,
    pub workspace_id: Uuid,
    /// The user who may see it, [`SHARED_OWNER`] or [`NOBODY`].
    pub owner_id: String,
    pub tags: Vec<String>,
    pub title: String,
    pub body: String,
    pub path: String,
    pub updated_at: DateTime<Utc>,
}

/// The current docs for `ids` of one kind; ids with no doc (deleted, or no
/// longer indexed) are simply missing.
pub async fn load(conn: &mut PgConnection, kind: Kind, ids: &[Uuid]) -> sqlx::Result<Vec<Doc>> {
    let mut out = Vec::with_capacity(ids.len());
    // Page through large id lists so one statement never carries 10k ids.
    for chunk in ids.chunks(1000) {
        let mut docs: Vec<Doc> = sqlx::query_as(kind.select())
            .bind(chunk)
            .bind(Uuid::nil())
            .bind(i64::try_from(chunk.len()).unwrap_or(i64::MAX))
            .fetch_all(&mut *conn)
            .await?;
        for d in &mut docs {
            d.kind = Some(kind);
        }
        out.extend(docs);
    }
    Ok(out)
}

/// One page of every doc of `kind` after `after`, for a rebuild.
pub async fn load_page(
    conn: &mut PgConnection,
    kind: Kind,
    after: Uuid,
    page: i64,
) -> sqlx::Result<Vec<Doc>> {
    let mut docs: Vec<Doc> = sqlx::query_as(kind.select())
        .bind(None::<Vec<Uuid>>)
        .bind(after)
        .bind(page)
        .fetch_all(conn)
        .await?;
    for d in &mut docs {
        d.kind = Some(kind);
    }
    Ok(docs)
}

/// Outbox kinds the keyword index doesn't hold: tables only the on-device
/// semantic index (`vesper_knowledge::semantic`) reads, queued by
/// `migrations/00268_semantic_outbox_sources.sql`. A drain skips them for
/// the index but still broadcasts their [`crate::Change`]s, with the row's
/// workspace looked up by [`semantic_only_workspaces`].
pub const SEMANTIC_ONLY_KINDS: [&str; 4] = ["calendar", "annotation", "sheet", "mail_triage"];

/// `(id, workspace_id)` of the rows of a [`SEMANTIC_ONLY_KINDS`] kind, or
/// `None` for a kind nobody here knows.
fn semantic_only_workspace_sql(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "calendar" => "SELECT id, workspace_id FROM calendar_events WHERE id = ANY($1)",
        "annotation" => "SELECT id, workspace_id FROM reader_annotations WHERE id = ANY($1)",
        "sheet" => "SELECT id, workspace_id FROM sheet_workbooks WHERE id = ANY($1)",
        "mail_triage" => {
            "SELECT l.id, a.workspace_id FROM mail_triage_log l
             JOIN mail_accounts a ON a.id = l.account_id
             WHERE l.id = ANY($1)"
        }
        _ => return None,
    })
}

/// The workspace of each still-existing row among `ids` of the semantic-only
/// `kind`. Gone rows (and every row of an unknown kind) are missing.
pub async fn semantic_only_workspaces(
    conn: &mut PgConnection,
    kind: &str,
    ids: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
    let Some(sql) = semantic_only_workspace_sql(kind) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(1000) {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sql)
            .bind(chunk)
            .fetch_all(&mut *conn)
            .await?;
        out.extend(rows);
    }
    Ok(out)
}
