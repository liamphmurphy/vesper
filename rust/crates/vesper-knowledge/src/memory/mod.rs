//! Personal assistant per-person memory store.
//!
//! Every operation takes an [`Owner`] and touches only that person's entries:
//! there is no cross-person read or write.
//!
//! A person's memory splits in two: what the assistant remembers about the
//! person (`persona_id` `NULL`), and each persona's own memory of who it is
//! and of the moments it shared with the person (`persona_id` set). The
//! [`Owner`]'s `persona_id` and `scope` say which part an operation reaches.

use std::cmp::Ordering;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::Memory;
use vesper_search::{Kind, SearchRequest};

pub mod consolidate;
pub mod persona;
pub mod secrets;

pub use consolidate::{Merge, run_consolidation};
pub use persona::{PERSONA_BUDGET, persona_markdown};
pub use secrets::{detect_secret, detect_secret_one};

/// The person's memory types a ticket run may read (`Scope::Run`).
pub const RUN_TYPES: &[&str] = &["project", "work"];

/// The kinds of memory an entry can be. A moment (something the persona and
/// the person shared) belongs in a persona's own memory only.
pub const TYPES: &[&str] = &[
    "preference",
    "project",
    "person",
    "life",
    "work",
    "fact",
    "other",
    TYPE_MOMENT,
];

pub const TYPE_MOMENT: &str = "moment";

const MAX_TITLE: usize = 200;
const MAX_SUMMARY: usize = 300;
const MAX_BODY: usize = 20_000;
const MAX_TAGS: usize = 12;
const MAX_TAG: usize = 40;
pub(crate) const MAX_REASON: usize = 300;

/// Caps the candidate pool of recent entries the always-loaded index fills
/// from (Space entries first); `search_memory` covers the long tail.
pub const INDEX_SIZE: usize = 20;

/// The most preferences the index lists. Preferences change how every reply
/// is written, so they come first, whatever the chat is about.
pub const INDEX_PREFERENCES: usize = 12;

/// The most non-preference entries the index lists: those the chat's opening
/// message matches, then the newest.
pub const INDEX_OTHERS: usize = 8;

/// How many of [`INDEX_OTHERS`] the opening message's matches may take.
pub const INDEX_RELEVANT: usize = 6;

/// The rendered index's entry lines stop before passing this many bytes. It
/// is loaded into every turn's instructions, on every harness.
pub const INDEX_BYTE_BUDGET: usize = 1_536;

/// A summary longer than this is cut (on a character boundary) in the index;
/// read_memory has the whole entry.
pub const INDEX_SUMMARY_CHARS: usize = 110;

/// How much of the opening message ranks entries; enough to say what the
/// chat is about.
const INDEX_QUERY_CHARS: usize = 400;

/// Near-duplicate thresholds (`pg_trgm` similarity, 0–1).
const DUP_TITLE: f64 = 0.6;
const DUP_SUMMARY: f64 = 0.75;

/// How much of a person's memory an [`Owner`] reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Exactly `persona_id`'s memory (the person's own when `None`).
    #[default]
    #[serde(rename = "")]
    Own,
    /// The person's own plus `persona_id`'s: a persona chat.
    Chat,
    /// What a ticket run may read: the person's `project` and `work` entries
    /// (never life, preferences or anything else private) plus its persona's
    /// own memory.
    Run,
    /// Every persona's, none of the person's own.
    Personas,
    /// Everything: the person's memory manager.
    All,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Chat => "chat",
            Self::Run => "run",
            Self::Personas => "personas",
            Self::All => "all",
        }
    }
}

/// The one person whose memory an operation reads or writes, and which part
/// of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Owner {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// The persona whose own memory this is; `None` is the person's own
    /// memory. `save` always writes exactly here.
    pub persona_id: Option<Uuid>,
    /// Widens what reads, edits and deletes reach beyond `persona_id`'s
    /// memory. Default (`Scope::Own`) reaches only that memory.
    pub scope: Scope,
    /// The chat space the owner is in, when it keeps its own memory: the
    /// person's memory also reaches that space's entries, and what is saved
    /// about the person goes there. `None` reaches no space's entries
    /// (`Scope::All` reaches every one regardless).
    pub space_id: Option<Uuid>,
}

impl Owner {
    /// The person's own memory, in the same space.
    pub fn person(&self) -> Self {
        Self {
            workspace_id: self.workspace_id,
            user_id: self.user_id,
            persona_id: None,
            scope: Scope::Own,
            space_id: self.space_id,
        }
    }

    /// One persona's own memory, which no space keeps apart.
    pub fn persona(&self, id: Uuid) -> Self {
        Self {
            workspace_id: self.workspace_id,
            user_id: self.user_id,
            persona_id: Some(id),
            scope: Scope::Own,
            space_id: None,
        }
    }

    /// `self` inside a space that keeps its own memory; `None` is outside any.
    pub fn in_space(&self, id: Option<Uuid>) -> Self {
        let mut out = *self;
        out.space_id = id;
        out
    }

    /// The space a save lands in: the owner's, for the person's memory.
    fn save_space(&self) -> Option<Uuid> {
        if self.persona_id.is_some() {
            None
        } else {
            self.space_id
        }
    }
}

/// Records where a memory came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    /// e.g. `"chat 01a1…"` or `"manual"`.
    pub label: String,
    pub chat_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
}

/// A memory to save. `r#type` defaults to `"other"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    pub title: String,
    pub summary: String,
    pub body: String,
    pub tags: Vec<String>,
    pub r#type: String,
}

/// Changes some fields of an entry; `None` leaves a field alone. `move_entry`
/// moves the entry to `to_persona`'s own memory, or the person's when `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Patch {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub tags: Option<Vec<String>>,
    pub r#type: Option<String>,
    pub move_entry: bool,
    pub to_persona: Option<Uuid>,
}

/// Says whether `save` added an entry or updated a near-duplicate; `previous`
/// is that entry as it was before the update.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveResult {
    pub memory: Memory,
    pub updated: bool,
    pub previous: Option<Memory>,
}

/// Filters `find` and `count`. An empty `text` lists newest change first, or
/// newest first with `by_created`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub r#type: String,
    pub include_retired: bool,
    pub by_created: bool,
    /// When set, keeps only that space's entries.
    pub space: Option<Uuid>,
    pub limit: i64,
    pub offset: i64,
}

/// A memory with its search rank (`0.0` when listing).
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub memory: Memory,
    pub rank: f64,
}

/// One line of the always-loaded index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub id: Uuid,
    pub title: String,
    pub summary: String,
    #[serde(rename = "type")]
    pub r#type: String,
    /// Says the entry is the current space's, not the general memory's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space: bool,
}

#[derive(Debug, sqlx::FromRow)]
struct NearDuplicateRow {
    #[sqlx(flatten)]
    memory: Memory,
    #[allow(dead_code)]
    score: f64,
    title_score: f64,
}

/// Memory service backed by Postgres.
#[derive(Debug, Clone)]
pub struct Service {
    pub(crate) pool: PgPool,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Adds a memory to exactly `owner.persona_id`'s memory (the person's own
    /// when `None`), or updates that memory's near-duplicate entry instead. A
    /// moment is always added: each is its own thing. Secrets are refused.
    pub async fn save(
        &self,
        owner: &Owner,
        input: Input,
        src: &Source,
    ) -> Result<SaveResult, AppError> {
        let type_given = !input.r#type.trim().is_empty();
        let input = normalize_input(input)?;
        check_moment(&input.r#type, owner.persona_id)?;

        let o = Owner {
            workspace_id: owner.workspace_id,
            user_id: owner.user_id,
            persona_id: owner.persona_id,
            scope: Scope::Own,
            space_id: owner.save_space(),
        };

        if let Some(pid) = o.persona_id {
            self.check_persona(&o, pid).await?;
        }

        let dup: Option<NearDuplicateRow> = if input.r#type != TYPE_MOMENT {
            sqlx::query_as(
                "SELECT m.*,
                        greatest(
                          similarity(lower(m.title), lower($5::text)),
                          CASE WHEN $6::text <> '' AND m.summary <> ''
                               THEN similarity(lower(m.summary), lower($6::text))
                               ELSE 0 END
                        )::float8 AS score,
                        similarity(lower(m.title), lower($5::text))::float8 AS title_score
                 FROM memories m
                 WHERE m.workspace_id = $1 AND m.user_id = $2
                   AND m.persona_id IS NOT DISTINCT FROM $3
                   AND m.space_id IS NOT DISTINCT FROM $4
                   AND m.superseded_by IS NULL AND m.type <> 'moment'
                   AND (similarity(lower(m.title), lower($5::text)) >= $7::float8
                        OR ($6::text <> '' AND m.summary <> ''
                            AND similarity(lower(m.summary), lower($6::text)) >= $8::float8))
                 ORDER BY score DESC, m.updated_at DESC
                 LIMIT 1",
            )
            .bind(o.workspace_id)
            .bind(o.user_id)
            .bind(o.persona_id)
            .bind(o.space_id)
            .bind(&input.title)
            .bind(&input.summary)
            .bind(DUP_TITLE)
            .bind(DUP_SUMMARY)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?
        } else {
            None
        };

        if let Some(dup) = dup {
            let prev = dup.memory;
            let mut p = Patch {
                tags: Some(merge_tags(&prev.tags, &input.tags)),
                ..Patch::default()
            };
            // A match on the summary alone keeps the entry's title.
            if dup.title_score >= DUP_TITLE {
                p.title = Some(input.title);
            }
            if !input.summary.is_empty() {
                p.summary = Some(input.summary);
            }
            if !input.body.is_empty() {
                p.body = Some(input.body);
            }
            if type_given {
                p.r#type = Some(input.r#type);
            }
            let updated = self.update_raw(&o, prev.id, &p, src).await?;
            return Ok(SaveResult {
                memory: updated,
                updated: true,
                previous: Some(prev),
            });
        }

        let created: Memory = sqlx::query_as(
            "INSERT INTO memories (
               workspace_id, user_id, persona_id, space_id,
               title, summary, body, tags, type, source, source_chat_id, source_run_id
             )
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8::text[], $9, $10, $11, $12)
             RETURNING *",
        )
        .bind(o.workspace_id)
        .bind(o.user_id)
        .bind(o.persona_id)
        .bind(o.space_id)
        .bind(&input.title)
        .bind(&input.summary)
        .bind(&input.body)
        .bind(&input.tags)
        .bind(&input.r#type)
        .bind(&src.label)
        .bind(src.chat_id)
        .bind(src.run_id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(SaveResult {
            memory: created,
            updated: false,
            previous: None,
        })
    }

    /// Edits an entry `owner` reaches and, with `patch.move_entry`, moves it
    /// between the person's and a persona's memory. A non-empty `src.label`
    /// replaces the entry's source.
    pub async fn update(
        &self,
        owner: &Owner,
        id: Uuid,
        mut patch: Patch,
        src: &Source,
    ) -> Result<Memory, AppError> {
        if let Some(ref title) = patch.title {
            let trimmed = title.trim().to_string();
            check_len("title", &trimmed, 1, MAX_TITLE)?;
            patch.title = Some(trimmed);
        }
        if let Some(ref summary) = patch.summary {
            let cleaned = one_line(summary);
            check_len("summary", &cleaned, 0, MAX_SUMMARY)?;
            patch.summary = Some(cleaned);
        }
        if let Some(ref body) = patch.body {
            let trimmed = body.trim().to_string();
            check_len("body", &trimmed, 0, MAX_BODY)?;
            patch.body = Some(trimmed);
        }
        if let Some(ref tags) = patch.tags {
            patch.tags = Some(normalize_tags(tags)?);
        }
        if let Some(ref typ) = patch.r#type
            && !TYPES.contains(&typ.as_str())
        {
            return Err(AppError::invalid(
                "type",
                format!("must be one of {}", TYPES.join(", ")),
            ));
        }
        check_secrets(
            patch.title.as_deref().unwrap_or(""),
            patch.summary.as_deref().unwrap_or(""),
            patch.body.as_deref().unwrap_or(""),
            patch.tags.as_deref().unwrap_or(&[]),
        )?;
        if patch.move_entry || patch.r#type.as_deref() == Some(TYPE_MOMENT) {
            self.check_placement(owner, id, &patch).await?;
        }
        self.update_raw(owner, id, &patch, src).await
    }

    /// Refuses a patch that would leave a moment in the person's memory, move
    /// a retired entry, or move an entry to someone else's persona.
    async fn check_placement(
        &self,
        owner: &Owner,
        id: Uuid,
        patch: &Patch,
    ) -> Result<(), AppError> {
        let cur = self.get(owner, id).await?;
        let mut persona = cur.persona_id;
        let mut typ = cur.r#type.as_str();
        if patch.move_entry {
            if cur.superseded_by.is_some() {
                return Err(AppError::invalid(
                    "id",
                    "a retired entry can't move; restore it first",
                ));
            }
            persona = patch.to_persona;
        }
        if let Some(ref t) = patch.r#type {
            typ = t.as_str();
        }
        check_moment(typ, persona)?;
        if patch.move_entry
            && let Some(to_persona) = patch.to_persona
        {
            self.check_persona(owner, to_persona).await?;
        }
        Ok(())
    }

    /// Refuses a persona that isn't one of `owner`'s person's.
    async fn check_persona(&self, owner: &Owner, id: Uuid) -> Result<(), AppError> {
        let row: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        if row.is_none() {
            return Err(AppError::invalid(
                "persona_id",
                "must be one of your personas",
            ));
        }
        Ok(())
    }

    async fn update_raw(
        &self,
        owner: &Owner,
        id: Uuid,
        patch: &Patch,
        src: &Source,
    ) -> Result<Memory, AppError> {
        let source_label: Option<&str> = if src.label.is_empty() {
            None
        } else {
            Some(&src.label)
        };
        let source_chat_id = if source_label.is_some() {
            src.chat_id
        } else {
            None
        };
        let source_run_id = if source_label.is_some() {
            src.run_id
        } else {
            None
        };

        let row: Option<Memory> = sqlx::query_as(
            "UPDATE memories SET
               title = coalesce($7, title),
               summary = coalesce($8, summary),
               body = coalesce($9, body),
               tags = coalesce($10::text[], tags),
               type = coalesce($11, type),
               persona_id = CASE WHEN $12::bool THEN $13::uuid ELSE persona_id END,
               space_id = CASE WHEN $12::bool AND $13::uuid IS NOT NULL THEN NULL ELSE space_id END,
               source = coalesce($14, source),
               source_chat_id = CASE WHEN $14::text IS NULL THEN source_chat_id ELSE $15 END,
               source_run_id = CASE WHEN $14::text IS NULL THEN source_run_id ELSE $16 END,
               updated_at = now()
             WHERE memories.id = $1 AND memories.workspace_id = $2 AND memories.user_id = $3
               AND CASE $4::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN memories.persona_id IS NOT NULL
                     WHEN 'chat' THEN memories.persona_id IS NULL OR memories.persona_id = $5
                     ELSE memories.persona_id IS NOT DISTINCT FROM $5
                   END
               AND ($4::text = 'all' OR memories.space_id IS NULL OR memories.space_id = $6)
               AND (NOT $12::bool OR $13::uuid IS NULL OR EXISTS (
                 SELECT 1 FROM personas p
                 WHERE p.id = $13 AND p.workspace_id = $2 AND p.user_id = $3
               ))
             RETURNING *",
        )
        .bind(id)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .bind(patch.title.as_deref())
        .bind(patch.summary.as_deref())
        .bind(patch.body.as_deref())
        .bind(patch.tags.as_deref())
        .bind(patch.r#type.as_deref())
        .bind(patch.move_entry)
        .bind(patch.to_persona)
        .bind(source_label)
        .bind(source_chat_id)
        .bind(source_run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        row.ok_or_else(AppError::not_found)
    }

    /// Retires an entry in favour of another live entry of the same memory
    /// (the person's own, or the same persona's), recording why, or restores
    /// it when `by` is `None`. A restored entry is never merged by
    /// consolidation again.
    pub async fn supersede(
        &self,
        owner: &Owner,
        id: Uuid,
        by: Option<Uuid>,
        reason: &str,
    ) -> Result<Memory, AppError> {
        if by == Some(id) {
            return Err(AppError::invalid(
                "superseded_by",
                "an entry can't supersede itself",
            ));
        }
        let retired_reason = truncate(&one_line(reason), MAX_REASON);
        let restored_by_person = by.is_none();

        let row: Option<Memory> = sqlx::query_as(
            "UPDATE memories m
             SET superseded_by = $7,
                 retired_reason = CASE WHEN $7::uuid IS NULL THEN '' ELSE $8::text END,
                 retired_at = CASE WHEN $7::uuid IS NULL THEN NULL ELSE now() END,
                 consolidation_exempt = consolidation_exempt OR ($7::uuid IS NULL AND $9::bool),
                 updated_at = now()
             WHERE m.id = $1 AND m.workspace_id = $2 AND m.user_id = $3
               AND CASE $4::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN m.persona_id IS NOT NULL
                     WHEN 'run' THEN (m.persona_id IS NULL AND m.type IN ('project', 'work')) OR m.persona_id = $5
                     WHEN 'chat' THEN m.persona_id IS NULL OR m.persona_id = $5
                     ELSE m.persona_id IS NOT DISTINCT FROM $5
                   END
               AND ($4::text = 'all' OR m.space_id IS NULL OR m.space_id = $6)
               AND ($7::uuid IS NULL OR EXISTS (
                 SELECT 1 FROM memories n
                 WHERE n.id = $7 AND n.workspace_id = $2 AND n.user_id = $3
                   AND n.persona_id IS NOT DISTINCT FROM m.persona_id
                   AND n.space_id IS NOT DISTINCT FROM m.space_id
                   AND n.superseded_by IS NULL
                 FOR SHARE
               ))
             RETURNING *",
        )
        .bind(id)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .bind(by)
        .bind(&retired_reason)
        .bind(restored_by_person)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        match row {
            Some(m) => Ok(m),
            None if by.is_some() => {
                // Distinguish missing entry from invalid target.
                self.get(owner, id).await?;
                Err(AppError::invalid(
                    "superseded_by",
                    "must be another current entry of the same memory",
                ))
            }
            None => Err(AppError::not_found()),
        }
    }

    pub async fn get(&self, owner: &Owner, id: Uuid) -> Result<Memory, AppError> {
        let row: Option<Memory> = sqlx::query_as(
            "SELECT * FROM memories
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
               AND CASE $4::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN persona_id IS NOT NULL
                     WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $5
                     WHEN 'chat' THEN persona_id IS NULL OR persona_id = $5
                     ELSE persona_id IS NOT DISTINCT FROM $5
                   END
               AND ($4::text = 'all' OR space_id IS NULL OR space_id = $6)",
        )
        .bind(id)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        row.ok_or_else(AppError::not_found)
    }

    /// The newest live entry `owner` reaches whose title is `title`, ignoring
    /// case and surrounding space. The always-loaded index lists titles, not
    /// ids, so this is how a model opens an entry it read there.
    pub async fn get_by_title(&self, owner: &Owner, title: &str) -> Result<Memory, AppError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(AppError::not_found());
        }
        let row: Option<Memory> = sqlx::query_as(
            "SELECT * FROM memories
             WHERE lower(title) = lower($1) AND workspace_id = $2 AND user_id = $3
               AND superseded_by IS NULL
               AND CASE $4::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN persona_id IS NOT NULL
                     WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $5
                     WHEN 'chat' THEN persona_id IS NULL OR persona_id = $5
                     ELSE persona_id IS NOT DISTINCT FROM $5
                   END
               AND ($4::text = 'all' OR space_id IS NULL OR space_id = $6)
             ORDER BY (space_id IS NOT NULL) DESC, updated_at DESC, id DESC
             LIMIT 1",
        )
        .bind(title)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        row.ok_or_else(AppError::not_found)
    }

    /// Searches (ranked) when `q.text` is set, and lists otherwise.
    pub async fn find(&self, owner: &Owner, q: &Query) -> Result<Vec<Hit>, AppError> {
        let limit = if q.limit <= 0 || q.limit > 200 {
            20
        } else {
            q.limit
        };
        let typ: Option<&str> = if q.r#type.is_empty() {
            None
        } else {
            if !TYPES.contains(&q.r#type.as_str()) {
                return Err(AppError::invalid(
                    "type",
                    format!("must be one of {}", TYPES.join(", ")),
                ));
            }
            Some(q.r#type.as_str())
        };
        let text = q.text.trim();
        if text.is_empty() {
            let rows: Vec<Memory> = sqlx::query_as(
                "SELECT * FROM memories
                 WHERE workspace_id = $1 AND user_id = $2
                   AND CASE $3::text
                         WHEN 'all' THEN true
                         WHEN 'personas' THEN persona_id IS NOT NULL
                         WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $4
                         WHEN 'chat' THEN persona_id IS NULL OR persona_id = $4
                         ELSE persona_id IS NOT DISTINCT FROM $4
                       END
                   AND ($3::text = 'all' OR space_id IS NULL OR space_id = $5)
                   AND ($6::bool OR superseded_by IS NULL)
                   AND ($7::text IS NULL OR type = $7)
                   AND ($8::uuid IS NULL OR space_id = $8)
                 ORDER BY CASE WHEN $9::bool THEN created_at ELSE updated_at END DESC, id DESC
                 LIMIT $10 OFFSET $11",
            )
            .bind(owner.workspace_id)
            .bind(owner.user_id)
            .bind(owner.scope.as_str())
            .bind(owner.persona_id)
            .bind(owner.space_id)
            .bind(q.include_retired)
            .bind(typ)
            .bind(q.space)
            .bind(q.by_created)
            .bind(limit)
            .bind(q.offset.max(0))
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;

            return Ok(rows
                .into_iter()
                .map(|memory| Hit { memory, rank: 0.0 })
                .collect());
        }

        // The index ranks the person's memories (partial words and typos
        // match too); the SQL keeps the ones this scope may see.
        let mut req = SearchRequest::new(owner.workspace_id, text)
            .kinds([Kind::Memory])
            .viewer(owner.user_id)
            .limit(usize::try_from(limit.saturating_mul(4)).map_or(50, |n| n.clamp(50, 500)))
            .snippets(false)
            .typing();
        if let Some(t) = typ {
            req = req.any_tags([format!("type:{t}")]);
        }
        let found = vesper_search::search(&self.pool, req)
            .await
            .map_err(AppError::internal)?;
        let ids: Vec<Uuid> = found.hits.iter().map(|h| h.id).collect();
        let rows: Vec<Memory> = sqlx::query_as(
            "SELECT m.*
             FROM memories m
             WHERE m.workspace_id = $1 AND m.user_id = $2
               AND CASE $3::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN m.persona_id IS NOT NULL
                     WHEN 'run' THEN (m.persona_id IS NULL AND m.type IN ('project', 'work')) OR m.persona_id = $4
                     WHEN 'chat' THEN m.persona_id IS NULL OR m.persona_id = $4
                     ELSE m.persona_id IS NOT DISTINCT FROM $4
                   END
               AND ($3::text = 'all' OR m.space_id IS NULL OR m.space_id = $5)
               AND ($6::bool OR m.superseded_by IS NULL)
               AND ($7::text IS NULL OR m.type = $7)
               AND ($8::uuid IS NULL OR m.space_id = $8)
               AND m.id = ANY($9::uuid[])",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .bind(q.include_retired)
        .bind(typ)
        .bind(q.space)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let rank: std::collections::HashMap<Uuid, f32> =
            found.hits.iter().map(|h| (h.id, h.score)).collect();
        let mut hits: Vec<Hit> = rows
            .into_iter()
            .map(|memory| Hit {
                rank: f64::from(rank.get(&memory.id).copied().unwrap_or_default()),
                memory,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.rank
                .total_cmp(&a.rank)
                .then_with(|| b.memory.updated_at.cmp(&a.memory.updated_at))
                .then_with(|| b.memory.id.cmp(&a.memory.id))
        });
        hits.truncate(usize::try_from(limit).unwrap_or(20));
        Ok(hits)
    }

    /// How many entries match `q`'s type and retired filter (not its text).
    pub async fn count(&self, owner: &Owner, q: &Query) -> Result<usize, AppError> {
        let typ: Option<&str> = if q.r#type.is_empty() {
            None
        } else {
            Some(q.r#type.as_str())
        };
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories
             WHERE workspace_id = $1 AND user_id = $2
               AND CASE $3::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN persona_id IS NOT NULL
                     WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $4
                     WHEN 'chat' THEN persona_id IS NULL OR persona_id = $4
                     ELSE persona_id IS NOT DISTINCT FROM $4
                   END
               AND ($3::text = 'all' OR space_id IS NULL OR space_id = $5)
               AND ($6::bool OR superseded_by IS NULL)
               AND ($7::text IS NULL OR type = $7)
               AND ($8::uuid IS NULL OR space_id = $8)",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .bind(q.include_retired)
        .bind(typ)
        .bind(q.space)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// The entries the always-loaded index lists, in order, and the total
    /// number of live entries. Personas' own memories are never in it.
    ///
    /// First up to [`INDEX_PREFERENCES`] preferences, then up to
    /// [`INDEX_OTHERS`] other entries: those `opening` (the chat's first
    /// message) matches best, up to [`INDEX_RELEVANT`], then the newest
    /// (Space entries first; project entries take at most half of those
    /// slots while others remain, so project churn can't evict personal
    /// facts). Everything is cut to [`INDEX_BYTE_BUDGET`]. Keying on the
    /// opening message rather than the latest one keeps a chat's index the
    /// same from turn to turn, so the cached instruction prefix after it
    /// survives; Auto-RAG covers what each turn's own message needs.
    pub async fn index(
        &self,
        owner: &Owner,
        opening: &str,
    ) -> Result<(Vec<IndexEntry>, usize), AppError> {
        let o = owner.person();
        let preferences = self
            .find(
                &o,
                &Query {
                    r#type: "preference".into(),
                    limit: i64::try_from(INDEX_SIZE).unwrap_or(20),
                    ..Query::default()
                },
            )
            .await?;
        let mut preferences: Vec<Memory> = preferences.into_iter().map(|h| h.memory).collect();
        preferences.sort_by(compare_memories_for_index);
        preferences.truncate(INDEX_PREFERENCES);

        let query = opening_query(opening);
        let relevant: Vec<Memory> = if query.is_empty() {
            Vec::new()
        } else {
            self.find(
                &o,
                &Query {
                    text: query,
                    limit: i64::try_from(INDEX_SIZE).unwrap_or(20),
                    ..Query::default()
                },
            )
            .await?
            .into_iter()
            .map(|h| h.memory)
            .filter(|m| m.r#type != "preference")
            .take(INDEX_RELEVANT)
            .collect()
        };

        let recent = self.recent_index_candidates(&o).await?;
        let total = self.count(&o, &Query::default()).await?;

        let mut seen: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
        let mut out: Vec<IndexEntry> = Vec::new();
        let mut others = 0usize;
        let entry = |m: Memory| IndexEntry {
            id: m.id,
            title: m.title,
            summary: m.summary,
            r#type: m.r#type,
            space: m.space_id.is_some(),
        };
        for m in preferences {
            if seen.insert(m.id) {
                out.push(entry(m));
            }
        }
        let recent_slots = INDEX_OTHERS - relevant.len();
        let recent = select_index_memories(recent, recent_slots, recent_slots.div_ceil(2));
        for m in relevant.into_iter().chain(recent) {
            if others == INDEX_OTHERS {
                break;
            }
            if seen.insert(m.id) {
                others += 1;
                out.push(entry(m));
            }
        }
        Ok((fit_index_budget(out), total))
    }

    /// Up to [`INDEX_SIZE`] newest live entries per bucket (project or not),
    /// Space entries first: what [`select_index_memories`] picks from.
    async fn recent_index_candidates(&self, o: &Owner) -> Result<Vec<Memory>, AppError> {
        let rows: Vec<Memory> = sqlx::query_as(
            "SELECT m.* FROM memories m
             WHERE m.workspace_id = $1 AND m.user_id = $2
               AND m.id IN (
                 SELECT ranked.id FROM (
                   SELECT m2.id, row_number() OVER (
                     PARTITION BY (m2.type = 'project')
                     ORDER BY (m2.space_id IS NOT NULL) DESC, m2.updated_at DESC, m2.id DESC
                   ) AS rn
                   FROM memories m2
                   WHERE m2.workspace_id = $1 AND m2.user_id = $2
                     AND m2.persona_id IS NULL
                     AND (m2.space_id IS NULL OR m2.space_id = $3)
                     AND m2.superseded_by IS NULL
                     AND m2.type <> 'preference'
                 ) ranked
                 WHERE ranked.rn <= $4::bigint
               )
             ORDER BY m.updated_at DESC, m.id DESC",
        )
        .bind(o.workspace_id)
        .bind(o.user_id)
        .bind(o.space_id)
        .bind(INDEX_SIZE as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(rows)
    }

    async fn clear_suggestions(&self, owner: &Owner) -> Result<(), AppError> {
        sqlx::query("DELETE FROM chat_suggestions WHERE workspace_id = $1 AND user_id = $2")
            .bind(owner.workspace_id)
            .bind(owner.user_id)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    /// Deletes an entry `owner` reaches and everything it superseded.
    pub async fn forget(&self, owner: &Owner, id: Uuid) -> Result<(), AppError> {
        self.clear_suggestions(owner).await?;
        let res = sqlx::query(
            "DELETE FROM memories
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3
               AND CASE $4::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN persona_id IS NOT NULL
                     WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $5
                     WHEN 'chat' THEN persona_id IS NULL OR persona_id = $5
                     ELSE persona_id IS NOT DISTINCT FROM $5
                   END
               AND ($4::text = 'all' OR space_id IS NULL OR space_id = $6)",
        )
        .bind(id)
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Forgets everything `owner` reaches and returns how many entries went
    /// (superseded entries cascade, so only top-level rows are counted).
    pub async fn delete_all(&self, owner: &Owner) -> Result<usize, AppError> {
        self.clear_suggestions(owner).await?;
        let res = sqlx::query(
            "DELETE FROM memories
             WHERE workspace_id = $1 AND user_id = $2
               AND CASE $3::text
                     WHEN 'all' THEN true
                     WHEN 'personas' THEN persona_id IS NOT NULL
                     WHEN 'run' THEN (persona_id IS NULL AND type IN ('project', 'work')) OR persona_id = $4
                     WHEN 'chat' THEN persona_id IS NULL OR persona_id = $4
                     ELSE persona_id IS NOT DISTINCT FROM $4
                   END
               AND ($3::text = 'all' OR space_id IS NULL OR space_id = $5)",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(owner.scope.as_str())
        .bind(owner.persona_id)
        .bind(owner.space_id)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;

        Ok(usize::try_from(res.rows_affected()).unwrap_or(0))
    }

    /// Returns every entry the person has, retired ones and personas'
    /// memories included, oldest first.
    pub async fn export(&self, owner: &Owner) -> Result<Vec<Memory>, AppError> {
        sqlx::query_as(
            "SELECT * FROM memories WHERE workspace_id = $1 AND user_id = $2 ORDER BY created_at, id",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)
    }
}

fn compare_memories_newest_first(a: &Memory, b: &Memory) -> Ordering {
    b.updated_at
        .cmp(&a.updated_at)
        .then_with(|| b.id.as_bytes().cmp(a.id.as_bytes()))
}

fn compare_memories_for_index(a: &Memory, b: &Memory) -> Ordering {
    b.space_id
        .is_some()
        .cmp(&a.space_id.is_some())
        .then_with(|| compare_memories_newest_first(a, b))
}

/// Picks up to `slots` of `rows`, at most `project_cap` of them project
/// entries while other entries remain, so project churn can't evict personal
/// facts; unused slots in either bucket spill over to the other. Space
/// entries first, then newest.
fn select_index_memories(rows: Vec<Memory>, slots: usize, project_cap: usize) -> Vec<Memory> {
    let mut personal = Vec::new();
    let mut project = Vec::new();
    for m in rows {
        if m.r#type == "project" {
            project.push(m);
        } else {
            personal.push(m);
        }
    }
    personal.sort_by(compare_memories_for_index);
    project.sort_by(compare_memories_for_index);

    let project_cap = project_cap.min(slots);
    let personal_quota = slots - project_cap;
    let mut take_personal = personal.len().min(personal_quota);
    let mut take_project = project.len().min(project_cap);
    let mut rem = slots.saturating_sub(take_personal + take_project);
    if rem > 0 {
        let extra = (personal.len() - take_personal).min(rem);
        take_personal += extra;
        rem -= extra;
        let extra_proj = (project.len() - take_project).min(rem);
        take_project += extra_proj;
    }

    let mut selected = Vec::with_capacity(take_personal + take_project);
    selected.extend(personal.into_iter().take(take_personal));
    selected.extend(project.into_iter().take(take_project));
    selected.sort_by(compare_memories_for_index);
    selected
}

/// Words too common to say what a chat is about.
const OPENING_STOPWORDS: &[&str] = &[
    "about", "after", "also", "and", "any", "are", "but", "can", "could", "does", "for", "from",
    "get", "had", "has", "have", "help", "her", "his", "how", "into", "its", "just", "like",
    "make", "may", "more", "need", "not", "now", "one", "our", "out", "please", "should", "some",
    "tell", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "want", "was", "were", "what", "when", "where", "which", "who", "why", "will", "with", "would",
    "you", "your",
];

/// The most words of the opening message the index search uses.
const OPENING_QUERY_WORDS: usize = 16;

/// The search for entries the chat's opening message is about: its distinct
/// meaningful words as alternatives (`a OR b OR …`). The search engine wants
/// every plain word to match, which a whole sentence never does; as
/// alternatives, an entry matching more of them ranks higher. Only letters
/// and digits pass through, so the message can't inject query syntax.
fn opening_query(opening: &str) -> String {
    let text: String = opening.chars().take(INDEX_QUERY_CHARS).collect();
    let mut words: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_alphanumeric()) {
        let w = w.to_lowercase();
        if w.chars().count() < 3 || OPENING_STOPWORDS.contains(&w.as_str()) || words.contains(&w) {
            continue;
        }
        words.push(w);
        if words.len() == OPENING_QUERY_WORDS {
            break;
        }
    }
    words.join(" OR ")
}

/// The leading `entries` whose index lines fit in [`INDEX_BYTE_BUDGET`].
/// [`Service::index`] applies it, so the ids it returns are exactly the ones
/// the rendered index shows (Auto-RAG skips those as already listed).
fn fit_index_budget(entries: Vec<IndexEntry>) -> Vec<IndexEntry> {
    let mut used = 0usize;
    entries
        .into_iter()
        .take_while(|e| {
            used += index_line(e).len();
            used <= INDEX_BYTE_BUDGET
        })
        .collect()
}

/// Renders the index for an assistant's context, entries in the order
/// [`Service::index`] returns them. Lines carry titles rather than ids, which
/// read_memory also accepts, and summaries are cut to [`INDEX_SUMMARY_CHARS`].
pub fn index_markdown(entries: &[IndexEntry], total: usize) -> String {
    let mut out = String::from("### Memory index\n\n");
    if total == 0 {
        out.push_str("Nothing remembered yet.\n");
        return out;
    }
    out.push_str(
        "Preferences first, then entries this chat may need. read_memory(title) opens one in full; search_memory finds the rest.\n\n",
    );
    for e in entries {
        out.push_str(&index_line(e));
    }
    if total > entries.len() {
        out.push_str("\n…and more not listed here; search_memory finds them.\n");
    }
    out
}

fn index_line(e: &IndexEntry) -> String {
    let mut line = format!("- [{}", e.r#type);
    if e.space {
        line.push_str(", this space");
    }
    let _ = write!(line, "] {}", e.title);
    if !e.summary.is_empty() {
        let mut summary: String = e.summary.chars().take(INDEX_SUMMARY_CHARS).collect();
        if summary.len() < e.summary.len() {
            summary = summary.trim_end().to_string();
            summary.push('…');
        }
        let _ = write!(line, ": {summary}");
    }
    line.push('\n');
    line
}

fn normalize_input(mut input: Input) -> Result<Input, AppError> {
    input.title = input.title.trim().to_string();
    input.summary = one_line(&input.summary);
    input.body = input.body.trim().to_string();
    if input.r#type.is_empty() {
        input.r#type = "other".to_string();
    }
    check_len("title", &input.title, 1, MAX_TITLE)?;
    check_len("summary", &input.summary, 0, MAX_SUMMARY)?;
    check_len("body", &input.body, 0, MAX_BODY)?;
    if !TYPES.contains(&input.r#type.as_str()) {
        return Err(AppError::invalid(
            "type",
            format!("must be one of {}", TYPES.join(", ")),
        ));
    }
    input.tags = normalize_tags(&input.tags)?;
    check_secrets(&input.title, &input.summary, &input.body, &input.tags)?;
    Ok(input)
}

fn check_moment(typ: &str, persona: Option<Uuid>) -> Result<(), AppError> {
    if typ == TYPE_MOMENT && persona.is_none() {
        return Err(AppError::invalid(
            "type",
            "a moment belongs in a persona's own memory, not the person's",
        ));
    }
    Ok(())
}

fn check_secrets(title: &str, summary: &str, body: &str, tags: &[String]) -> Result<(), AppError> {
    let joined_tags = tags.join(" ");
    for (field, value) in [
        ("title", title),
        ("summary", summary),
        ("body", body),
        ("tags", joined_tags.as_str()),
    ] {
        let kind = detect_secret_one(value);
        if !kind.is_empty() {
            return Err(AppError::invalid(
                field,
                format!(
                    "looks like it contains a {kind}; credentials and tokens are never stored in memory. Leave the secret out and save the rest"
                ),
            ));
        }
    }
    Ok(())
}

fn normalize_tags(tags: &[String]) -> Result<Vec<String>, AppError> {
    let mut out = Vec::new();
    for t in tags {
        let t = t
            .trim()
            .strip_prefix('#')
            .unwrap_or_else(|| t.trim())
            .trim()
            .to_lowercase();
        if t.is_empty() || out.contains(&t) {
            continue;
        }
        if t.chars().count() > MAX_TAG {
            return Err(AppError::invalid(
                "tags",
                format!("{t:?} is longer than {MAX_TAG} characters"),
            ));
        }
        out.push(t);
    }
    if out.len() > MAX_TAGS {
        return Err(AppError::invalid(
            "tags",
            format!("at most {MAX_TAGS} tags"),
        ));
    }
    Ok(out)
}

fn merge_tags(old: &[String], add: &[String]) -> Vec<String> {
    let mut out = old.to_vec();
    for t in add {
        if !out.contains(t) && out.len() < MAX_TAGS {
            out.push(t.clone());
        }
    }
    out
}

pub(crate) fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn check_len(field: &str, v: &str, lo: usize, hi: usize) -> Result<(), AppError> {
    let n = v.chars().count();
    if n < lo || n > hi {
        if lo > 0 {
            return Err(AppError::invalid(
                field,
                format!("must be {lo}–{hi} characters"),
            ));
        }
        return Err(AppError::invalid(
            field,
            format!("must be at most {hi} characters"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use vesper_db::{seed, testdb};

    fn is_invalid(err: &AppError) -> bool {
        matches!(err, AppError::Invalid { .. })
    }

    fn is_not_found(err: &AppError) -> bool {
        matches!(err, AppError::NotFound)
    }

    async fn setup_db() -> Option<(testdb::TestDb, Owner)> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        seed::run(&db.pool, &seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("test-hash".to_string())
        })
        .await
        .expect("seed");
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("seeded local user");
        let owner = Owner {
            workspace_id: me.workspace_id,
            user_id: me.id,
            ..Owner::default()
        };
        Some((db, owner))
    }

    async fn create_persona(pool: &PgPool, owner: &Owner, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO personas (workspace_id, user_id, name)
             VALUES ($1, $2, $3)
             RETURNING id",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("create persona")
    }

    async fn create_space(pool: &PgPool, owner: &Owner, name: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, instructions, connector_ids, space_memory)
             VALUES ($1, $2, $3, '', 'green', '', ARRAY[]::uuid[], true)
             RETURNING id",
        )
        .bind(owner.workspace_id)
        .bind(owner.user_id)
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("create chat space")
    }

    #[test]
    fn persona_markdown_rendering_and_budget() {
        assert_eq!(persona_markdown(&[], 0), "Nothing remembered yet.\n");
        let day = Utc.with_ymd_and_hms(2026, 11, 7, 12, 0, 0).unwrap();
        let m1_id = Uuid::new_v4();
        let m2_id = Uuid::new_v4();
        let entries = vec![
            Memory {
                id: m1_id,
                workspace_id: Uuid::nil(),
                user_id: Uuid::nil(),
                title: "Who I am".into(),
                summary: "Gwen".into(),
                body: "Late twenties, auburn hair.".into(),
                tags: vec![],
                r#type: "other".into(),
                source: String::new(),
                source_chat_id: None,
                source_run_id: None,
                superseded_by: None,
                created_at: day,
                updated_at: day,
                retired_reason: String::new(),
                retired_at: None,
                consolidation_exempt: false,
                persona_id: None,
                space_id: None,
                last_recalled_at: None,
                recall_count: 0,
            },
            Memory {
                id: m2_id,
                workspace_id: Uuid::nil(),
                user_id: Uuid::nil(),
                title: "River walk".into(),
                summary: "We talked about the book".into(),
                body: String::new(),
                tags: vec![],
                r#type: TYPE_MOMENT.into(),
                source: String::new(),
                source_chat_id: None,
                source_run_id: None,
                superseded_by: None,
                created_at: day,
                updated_at: day,
                retired_reason: String::new(),
                retired_at: None,
                consolidation_exempt: false,
                persona_id: None,
                space_id: None,
                last_recalled_at: None,
                recall_count: 0,
            },
        ];
        let got = persona_markdown(&entries, 2);
        for want in [
            "### Who you are",
            "#### Who I am",
            "Late twenties, auburn hair.",
            "### Shared moments",
            &format!("- 2026-11-07 `{m2_id}` River walk: We talked about the book"),
        ] {
            assert!(got.contains(want), "missing {want:?} in:\n{got}");
        }
        assert!(!got.contains("aren't loaded"));

        let mut big = Vec::new();
        for i in 0..40 {
            big.push(Memory {
                id: Uuid::new_v4(),
                workspace_id: Uuid::nil(),
                user_id: Uuid::nil(),
                title: format!("Trait {i}"),
                summary: String::new(),
                body: "x".repeat(1000),
                tags: vec![],
                r#type: "other".into(),
                source: String::new(),
                source_chat_id: None,
                source_run_id: None,
                superseded_by: None,
                created_at: day,
                updated_at: day,
                retired_reason: String::new(),
                retired_at: None,
                consolidation_exempt: false,
                persona_id: None,
                space_id: None,
                last_recalled_at: None,
                recall_count: 0,
            });
        }
        for i in 0..60 {
            big.push(Memory {
                id: Uuid::new_v4(),
                workspace_id: Uuid::nil(),
                user_id: Uuid::nil(),
                title: format!("Moment {i}"),
                summary: "a summary".into(),
                body: String::new(),
                tags: vec![],
                r#type: TYPE_MOMENT.into(),
                source: String::new(),
                source_chat_id: None,
                source_run_id: None,
                superseded_by: None,
                created_at: day,
                updated_at: day,
                retired_reason: String::new(),
                retired_at: None,
                consolidation_exempt: false,
                persona_id: None,
                space_id: None,
                last_recalled_at: None,
                recall_count: 0,
            });
        }
        let got = persona_markdown(&big, 150);
        assert!(got.len() <= PERSONA_BUDGET + 500);
        assert!(got.contains("Moment 0") && !got.contains("Moment 59"));
        assert!(got.contains("body not loaded"));
        assert!(got.contains("more of your entries aren't loaded here"));
    }

    #[tokio::test]
    async fn index_protects_personal_entries_from_project_churn() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let svc = Service::new(db.pool.clone());
        let src = Source {
            label: "manual".into(),
            ..Source::default()
        };

        let save_unique = |prefix: &str, typ: &str, n: usize| {
            let svc = svc.clone();
            let src = src.clone();
            let prefix = prefix.to_string();
            let typ = typ.to_string();
            async move {
                for i in 0..n {
                    let title = format!("{prefix} {}", Uuid::new_v4());
                    let r = svc
                        .save(
                            &person,
                            Input {
                                title,
                                r#type: typ.clone(),
                                ..Input::default()
                            },
                            &src,
                        )
                        .await
                        .unwrap_or_else(|e| panic!("save {typ} {i}: {e}"));
                    assert!(!r.updated, "unexpected merge into {}", r.memory.title);
                }
            }
        };
        // (preferences, other personal, project), in index order.
        let count_buckets = |idx: &[IndexEntry]| -> (usize, usize, usize) {
            let pref_prefix = idx.iter().take_while(|e| e.r#type == "preference").count();
            let mut personal = 0;
            let mut project = 0;
            for e in &idx[pref_prefix..] {
                assert_ne!(e.r#type, "preference", "preferences come first");
                if e.r#type == "project" {
                    project += 1;
                } else {
                    personal += 1;
                }
            }
            (pref_prefix, personal, project)
        };
        let half = INDEX_OTHERS.div_ceil(2);

        // 1. Preferences first; project churn takes at most half the rest.
        save_unique("pref", "preference", 5).await;
        save_unique("life", "life", 3).await;
        save_unique("work", "work", 2).await;
        save_unique("proj", "project", 55).await;
        let (idx, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 65);
        assert_eq!(count_buckets(&idx), (5, INDEX_OTHERS - half, half));

        // 2. Plenty of both: an even split.
        svc.delete_all(&person).await.unwrap();
        save_unique("fact", "fact", 40).await;
        save_unique("proj", "project", 40).await;
        let (idx, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 80);
        assert_eq!(count_buckets(&idx), (0, INDEX_OTHERS - half, half));

        // 3. Many preferences can't crowd out the other entries, and unused
        //    personal slots spill over to projects.
        svc.delete_all(&person).await.unwrap();
        save_unique("proj", "project", 5).await;
        save_unique("pref", "preference", 60).await;
        let (idx, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 65);
        assert_eq!(count_buckets(&idx), (INDEX_PREFERENCES, 0, 5));

        // 4. Only projects: they take every slot.
        svc.delete_all(&person).await.unwrap();
        save_unique("proj", "project", 60).await;
        let (idx, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 60);
        assert_eq!(count_buckets(&idx), (0, 0, INDEX_OTHERS));

        db.close().await;
    }

    #[tokio::test]
    async fn index_lists_entries_the_opening_message_matches() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let svc = Service::new(db.pool.clone());
        let src = Source {
            label: "manual".into(),
            ..Source::default()
        };
        let save = |title: String, typ: &'static str| {
            let svc = svc.clone();
            let src = src.clone();
            async move {
                svc.save(
                    &person,
                    Input {
                        title,
                        r#type: typ.into(),
                        ..Input::default()
                    },
                    &src,
                )
                .await
                .unwrap()
            }
        };
        // The oldest entry: recency alone would never list it.
        save("Drives a 2015 Honda Fit".into(), "fact").await;
        for i in 0..30 {
            save(
                format!("Unrelated project note {i} {}", Uuid::new_v4()),
                "project",
            )
            .await;
            save(
                format!("Unrelated life detail {i} {}", Uuid::new_v4()),
                "life",
            )
            .await;
        }

        let (plain, _) = svc.index(&person, "").await.unwrap();
        assert!(!plain.iter().any(|e| e.title.contains("Honda")));

        let (idx, _) = svc
            .index(&person, "What should I replace my Honda Fit with?")
            .await
            .unwrap();
        assert!(
            idx.iter().any(|e| e.title == "Drives a 2015 Honda Fit"),
            "{idx:?}"
        );
        assert!(idx.len() <= INDEX_PREFERENCES + INDEX_OTHERS);

        db.close().await;
    }

    #[tokio::test]
    async fn get_by_title_opens_the_live_entry_the_index_names() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let svc = Service::new(db.pool.clone());
        let src = Source {
            label: "manual".into(),
            ..Source::default()
        };
        let saved = svc
            .save(
                &person,
                Input {
                    title: "Prefers metric units".into(),
                    summary: "Kilometres and kilograms".into(),
                    r#type: "preference".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        let got = svc
            .get_by_title(&person, "  prefers METRIC units ")
            .await
            .unwrap();
        assert_eq!(got.id, saved.memory.id);
        assert!(svc.get_by_title(&person, "No such entry").await.is_err());
        assert!(svc.get_by_title(&person, "   ").await.is_err());
        // Another persona's own memory is out of the person's reach.
        let gwen = person.persona(Uuid::new_v4());
        assert!(
            svc.get_by_title(&gwen, "Prefers metric units")
                .await
                .is_err()
        );

        db.close().await;
    }

    #[tokio::test]
    async fn persona_memory_scoping() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let gwen_id = create_persona(&db.pool, &person, "Gwen").await;
        let coach_id = create_persona(&db.pool, &person, "Coach").await;
        let svc = Service::new(db.pool.clone());
        let src = Source {
            label: "manual".into(),
            ..Source::default()
        };

        svc.save(
            &person,
            Input {
                title: "Has two cats".into(),
                r#type: "fact".into(),
                ..Input::default()
            },
            &src,
        )
        .await
        .unwrap();
        let look = svc
            .save(
                &person.persona(gwen_id),
                Input {
                    title: "Has auburn hair".into(),
                    body: "Tortoiseshell glasses too.".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        // Same title in another memory is a new entry, not a near-duplicate.
        let r = svc
            .save(
                &person.persona(gwen_id),
                Input {
                    title: "Has two cats".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert!(!r.updated);

        svc.save(
            &person.persona(coach_id),
            Input {
                title: "Coached rowing".into(),
                ..Input::default()
            },
            &src,
        )
        .await
        .unwrap();
        let m1 = svc
            .save(
                &person.persona(gwen_id),
                Input {
                    title: "Walk by the river".into(),
                    r#type: TYPE_MOMENT.into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        let m2 = svc
            .save(
                &person.persona(gwen_id),
                Input {
                    title: "Walk by the river".into(),
                    r#type: TYPE_MOMENT.into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert!(!m2.updated && m2.memory.id != m1.memory.id);

        assert!(is_invalid(
            &svc.save(
                &person,
                Input {
                    title: "Nice day".into(),
                    r#type: TYPE_MOMENT.into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_invalid(
            &svc.save(
                &person.persona(gwen_id),
                Input {
                    title: "Deploy".into(),
                    body: concat!("key AKIA", "ABCDEFGHIJKLMNOP").into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_invalid(
            &svc.save(
                &person.persona(Uuid::new_v4()),
                Input {
                    title: "x".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));

        let (idx, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].title, "Has two cats");

        let gwen_hits = svc
            .find(
                &person.persona(gwen_id),
                &Query {
                    limit: 50,
                    ..Query::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(gwen_hits.len(), 4);

        let chat = Owner {
            workspace_id: person.workspace_id,
            user_id: person.user_id,
            persona_id: Some(gwen_id),
            scope: Scope::Chat,
            space_id: None,
        };
        let chat_hits = svc
            .find(
                &chat,
                &Query {
                    limit: 50,
                    ..Query::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(chat_hits.len(), 5);
        assert!(!chat_hits.iter().any(|h| h.memory.title.contains("rowing")));

        let all = Owner {
            scope: Scope::All,
            ..person
        };
        assert_eq!(
            svc.find(
                &all,
                &Query {
                    limit: 50,
                    ..Query::default()
                },
            )
            .await
            .unwrap()
            .len(),
            6
        );

        let personas_only = Owner {
            scope: Scope::Personas,
            ..person
        };
        assert_eq!(
            svc.count(&personas_only, &Query::default()).await.unwrap(),
            5
        );

        // Gwen's chat can't read, edit or forget Coach's entries.
        let coach_hits = svc
            .find(&person.persona(coach_id), &Query::default())
            .await
            .unwrap();
        let cid = coach_hits[0].memory.id;
        assert!(is_not_found(&svc.get(&chat, cid).await.unwrap_err()));
        assert!(is_not_found(
            &svc.update(
                &chat,
                cid,
                Patch {
                    title: Some("Hacked".into()),
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_not_found(&svc.forget(&chat, cid).await.unwrap_err()));
        assert!(is_not_found(
            &svc.get(&person, look.memory.id).await.unwrap_err()
        ));

        // Moving entries
        let cats = svc.find(&person, &Query::default()).await.unwrap();
        let moved = svc
            .update(
                &chat,
                cats[0].memory.id,
                Patch {
                    move_entry: true,
                    to_persona: Some(gwen_id),
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert_eq!(moved.persona_id, Some(gwen_id));
        let (_, total) = svc.index(&person, "").await.unwrap();
        assert_eq!(total, 0);

        let back = svc
            .update(
                &chat,
                moved.id,
                Patch {
                    move_entry: true,
                    to_persona: None,
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert_eq!(back.persona_id, None);

        assert!(is_invalid(
            &svc.update(
                &all,
                moved.id,
                Patch {
                    move_entry: true,
                    to_persona: Some(Uuid::new_v4()),
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_invalid(
            &svc.update(
                &chat,
                m1.memory.id,
                Patch {
                    move_entry: true,
                    to_persona: None,
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_invalid(
            &svc.update(
                &chat,
                moved.id,
                Patch {
                    r#type: Some(TYPE_MOMENT.into()),
                    ..Patch::default()
                },
                &src,
            )
            .await
            .unwrap_err()
        ));
        assert!(is_invalid(
            &svc.supersede(&chat, moved.id, Some(look.memory.id), "test")
                .await
                .unwrap_err()
        ));

        db.close().await;
    }

    #[tokio::test]
    async fn consolidate_stays_in_one_memory() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let gwen_id = create_persona(&db.pool, &person, "Gwen").await;
        let svc = Service::new(db.pool.clone());

        let mk = |o: Owner, title: &str, typ: &str| {
            let pool = db.pool.clone();
            let title = title.to_string();
            let typ = typ.to_string();
            async move {
                sqlx::query(
                    "INSERT INTO memories (workspace_id, user_id, persona_id, title, summary, body, tags, type, source)
                     VALUES ($1, $2, $3, $4, '', '', ARRAY[]::text[], $5, '')",
                )
                .bind(o.workspace_id)
                .bind(o.user_id)
                .bind(o.persona_id)
                .bind(title)
                .bind(typ)
                .execute(&pool)
                .await
                .unwrap();
            }
        };

        mk(person, "Loves hiking in the gorge", "fact").await;
        mk(person.persona(gwen_id), "Loves hiking in the gorge", "fact").await;
        mk(
            person.persona(gwen_id),
            "Hiking day at the gorge",
            TYPE_MOMENT,
        )
        .await;
        mk(
            person.persona(gwen_id),
            "Hiking day at the gorge",
            TYPE_MOMENT,
        )
        .await;
        let (merges, err) = svc.consolidate().await;
        assert!(err.is_none() && merges.is_empty());

        mk(
            person.persona(gwen_id),
            "Loves hiking in the gorge!",
            "fact",
        )
        .await;
        let (merges, err) = svc.consolidate().await;
        assert!(err.is_none());
        assert_eq!(merges.len(), 1);
        assert_eq!(merges[0].owner.persona_id, Some(gwen_id));

        db.close().await;
    }

    #[tokio::test]
    async fn space_memory_isolation() {
        let Some((db, person)) = setup_db().await else {
            return;
        };
        let health = create_space(&db.pool, &person, "Health").await;
        let novel = create_space(&db.pool, &person, "Novel").await;
        let svc = Service::new(db.pool.clone());
        let in_health = person.in_space(Some(health));
        let in_novel = person.in_space(Some(novel));
        let src = Source {
            label: "manual".into(),
            ..Source::default()
        };

        let general = svc
            .save(
                &person,
                Input {
                    title: "Prefers metric units".into(),
                    summary: "Use kilograms and kilometres".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        let protein = svc
            .save(
                &in_health,
                Input {
                    title: "Protein target".into(),
                    summary: "Aims for about 140 g a day".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert_eq!(protein.memory.space_id, Some(health));
        let plot = svc
            .save(
                &in_novel,
                Input {
                    title: "Second act twist".into(),
                    summary: "The broker is the narrator's sister".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();

        let outside = svc.find(&person, &Query::default()).await.unwrap();
        assert!(
            outside
                .iter()
                .any(|h| h.memory.title == "Prefers metric units")
        );
        assert!(!outside.iter().any(|h| h.memory.title == "Protein target"));

        let health_list = svc.find(&in_health, &Query::default()).await.unwrap();
        assert!(
            health_list
                .iter()
                .any(|h| h.memory.title == "Protein target")
        );
        assert!(
            health_list
                .iter()
                .any(|h| h.memory.title == "Prefers metric units")
        );
        assert!(
            !health_list
                .iter()
                .any(|h| h.memory.title == "Second act twist")
        );

        assert!(svc.get(&person, protein.memory.id).await.is_err());
        assert!(svc.get(&in_health, general.memory.id).await.is_ok());
        assert!(svc.forget(&in_novel, protein.memory.id).await.is_err());

        let (idx, _) = svc.index(&in_health, "").await.unwrap();
        let marked: Vec<_> = idx.iter().filter(|e| e.space).collect();
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0].title, "Protein target");
        let md = index_markdown(&idx, idx.len());
        assert!(md.contains("[other, this space] Protein target"));

        // Near-duplicate outside space creates new general entry.
        let again = svc
            .save(
                &person,
                Input {
                    title: "Protein target".into(),
                    summary: "Aims for about 140 g a day".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert!(!again.updated && again.memory.space_id.is_none());

        // Inside space updates the space's entry.
        let updated = svc
            .save(
                &in_health,
                Input {
                    title: "Protein target".into(),
                    summary: "Aims for 150 g a day now".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert!(updated.updated && updated.memory.id == protein.memory.id);

        // Manager (ScopeAll) sees everything and can filter by space.
        let all = Owner {
            scope: Scope::All,
            ..person
        };
        let novel_only = svc
            .find(
                &all,
                &Query {
                    space: Some(novel),
                    ..Query::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(novel_only.len(), 1);
        assert_eq!(novel_only[0].memory.id, plot.memory.id);

        // Persona memory never belongs to a space.
        let gwen_id = create_persona(&db.pool, &person, "Gwen").await;
        let own = svc
            .save(
                &in_health.persona(gwen_id),
                Input {
                    title: "Likes the gym".into(),
                    ..Input::default()
                },
                &src,
            )
            .await
            .unwrap();
        assert!(own.memory.space_id.is_none());

        db.close().await;
    }

    #[test]
    fn select_index_memories_prioritizes_space_entries_over_global_entries() {
        let now = chrono::Utc::now();
        let space_id = Uuid::now_v7();
        let make = |i: i64, space: Option<Uuid>, typ: &str| Memory {
            id: Uuid::now_v7(),
            workspace_id: Uuid::nil(),
            user_id: Uuid::nil(),
            title: format!("m-{i}"),
            summary: String::new(),
            body: String::new(),
            tags: Vec::new(),
            r#type: typ.into(),
            source: String::new(),
            source_chat_id: None,
            source_run_id: None,
            superseded_by: None,
            created_at: now + chrono::Duration::seconds(i),
            updated_at: now + chrono::Duration::seconds(i),
            retired_reason: String::new(),
            retired_at: None,
            consolidation_exempt: false,
            persona_id: None,
            space_id: space,
            last_recalled_at: None,
            recall_count: 0,
        };
        let mut rows = Vec::new();
        // Older space memories (timestamps 0..3)
        for i in 0..3 {
            rows.push(make(i, Some(space_id), "preference"));
        }
        // Newer global memories (timestamps 10..40) exceeding INDEX_SIZE
        for i in 10..40 {
            rows.push(make(i, None, "fact"));
        }
        let selected = select_index_memories(rows, INDEX_SIZE, INDEX_SIZE / 2);
        assert_eq!(selected.len(), INDEX_SIZE);
        let space_count = selected.iter().filter(|m| m.space_id.is_some()).count();
        assert_eq!(
            space_count, 3,
            "all space memories must survive index capping"
        );
        assert!(
            selected[..3].iter().all(|m| m.space_id.is_some()),
            "space memories should appear first in the index"
        );
    }

    fn entry(title: &str, summary: &str, typ: &str) -> IndexEntry {
        IndexEntry {
            id: Uuid::now_v7(),
            title: title.into(),
            summary: summary.into(),
            r#type: typ.into(),
            space: false,
        }
    }

    #[test]
    fn index_lines_name_entries_by_title_not_id() {
        let e = entry(
            "Prefers metric units",
            "Kilometres and kilograms",
            "preference",
        );
        let md = index_markdown(std::slice::from_ref(&e), 1);
        assert!(md.contains("- [preference] Prefers metric units: Kilometres and kilograms\n"));
        assert!(!md.contains(&e.id.to_string()), "{md}");
        assert!(md.contains("read_memory(title)"));
    }

    #[test]
    fn index_cuts_long_summaries_on_a_character_boundary() {
        let long = "é".repeat(INDEX_SUMMARY_CHARS + 40);
        let line = index_line(&entry("T", &long, "fact"));
        let summary = line
            .trim_end()
            .split_once(": ")
            .map(|(_, s)| s)
            .unwrap_or("");
        assert!(summary.ends_with('…'), "{line}");
        assert_eq!(summary.chars().count(), INDEX_SUMMARY_CHARS + 1);
        // Exactly at the limit: left whole.
        let exact = "a".repeat(INDEX_SUMMARY_CHARS);
        assert!(!index_line(&entry("T", &exact, "fact")).contains('…'));
    }

    #[test]
    fn opening_query_keeps_meaningful_words_as_alternatives() {
        assert_eq!(
            opening_query("What should I replace my Honda Fit with?"),
            "replace OR honda OR fit"
        );
        // Query syntax in the message is only text: no quotes, exclusions or
        // operators survive, and repeats collapse.
        assert_eq!(
            opening_query(r#""Honda" -fit OR honda AND (civic)"#),
            "honda OR fit OR civic"
        );
        assert_eq!(opening_query("hi, can you help?"), "");
        assert_eq!(opening_query(""), "");
        let long = (0..40)
            .map(|i| format!("word{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            opening_query(&long).split(" OR ").count(),
            OPENING_QUERY_WORDS
        );
    }

    #[test]
    fn index_stays_within_its_byte_budget() {
        let many: Vec<IndexEntry> = (0..200)
            .map(|i| {
                entry(
                    &format!("Entry number {i} with a longish title"),
                    &"x".repeat(300),
                    "fact",
                )
            })
            .collect();
        let fitted = fit_index_budget(many);
        assert!(!fitted.is_empty());
        let lines: usize = fitted.iter().map(|e| index_line(e).len()).sum();
        assert!(lines <= INDEX_BYTE_BUDGET, "{lines}");
        // Order is kept: the budget drops from the end, never the front.
        assert_eq!(fitted[0].title, "Entry number 0 with a longish title");
        let md = index_markdown(&fitted, 200);
        assert!(md.contains("…and more not listed here"));
    }
}
