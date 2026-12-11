//! Port of `server/internal/wiki/notes.go`: notes (artifacts of type `note`
//! addressed by path), saving and renaming them, agent write permissions and
//! suggestions.
//!
//! Go's `Result` is [`SaveResult`]; its `Version` is zero when nothing was
//! written, here `None`. `go s.OnPageSaved(...)` becomes a spawned task.
//! `Decide`'s mode argument is the harness [`Mode`] with `set` as a flag, as
//! in Go.

use std::collections::HashMap;

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Agent, Artifact, ArtifactVersion};
use vesper_harness::agentdef::{Mode, mode_for};

use super::queries::{
    db, decide_version, delete_artifact, get_artifact, get_artifact_version, list_suggestions,
    lock_artifact, lock_paths, lock_suggestion,
};
use super::reviews::ReviewDecision;
use super::service::{PageSavedEvent, Service};
use crate::artifacts::{
    self, Actor, NewVersion, NoteMetadata, PUBLISHED, PageChange, Properties, REJECTED, SUGGESTED,
    decode_properties, derived_note_path_in_folder, normalize_properties, note_audience,
    note_segment, rename_note_title_tx, string_list, valid_note_path, valid_page_title,
};
use crate::links::{self, resolve::ARTIFACT_COLUMNS};

/// Write modes for a note save.
pub const MODE_CREATE: &str = "create"; // fail if the page exists
pub const MODE_REPLACE: &str = "replace"; // create or replace the body
pub const MODE_APPEND: &str = "append"; // create, or add to the end of the body

/// One write to a note (Go `Save`).
#[derive(Debug, Clone, Default)]
pub struct Save {
    pub auto_path: bool,
    pub folder: String,
    /// Person REST saves identify an exact page even when paths overlap.
    pub page_id: Option<Uuid>,
    /// Person-only: empty preserves existing audience; new pages default to private.
    pub audience: String,
    pub title: Option<String>,
    pub properties: Option<Properties>,
    pub tags: Option<Vec<String>>,
    pub aliases: Option<Vec<String>>,
    pub path: String,
    pub body: String,
    /// Default replace.
    pub mode: String,
    /// Version note.
    pub note: String,
    /// Librarian actions always request review.
    pub force_suggestion: bool,
    /// The version the editor started from; stale saves are refused.
    pub base_id: Option<Uuid>,
}

/// What a save did (Go `Result`).
#[derive(Debug, Clone)]
pub struct SaveResult {
    pub note: Artifact,
    /// `None` when nothing was written.
    pub version: Option<ArtifactVersion>,
    pub created: bool,
    /// `published` or `suggested`.
    pub state: String,
}

fn apply(cur: &str, body: &str, mode: &str) -> String {
    if mode == MODE_APPEND && !cur.is_empty() {
        return format!(
            "{}\n\n{}",
            cur.trim_end_matches('\n'),
            body.trim_start_matches('\n')
        );
    }
    body.to_owned()
}

fn check_mode(m: &str) -> Result<&str, AppError> {
    match m {
        "" => Ok(MODE_REPLACE),
        MODE_CREATE | MODE_REPLACE | MODE_APPEND => Ok(m),
        _ => Err(AppError::invalid(
            "mode",
            "must be create, replace or append",
        )),
    }
}

/// A note's current body (`""` for a page that only has a suggestion so far)
/// and its version id.
pub(crate) async fn current(
    conn: &mut PgConnection,
    a: &Artifact,
) -> Result<(String, Option<Uuid>), AppError> {
    let Some(cur) = a.current_version_id else {
        return Ok((String::new(), None));
    };
    let v = get_artifact_version(conn, a.workspace_id, a.id, cur, pageview::from().user_id)
        .await?
        .ok_or(AppError::NotFound)?;
    match v.body_md {
        Some(b) => Ok((b, Some(v.id))),
        None => Ok((String::new(), None)),
    }
}

fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
}

impl Service {
    /// Go `write`: saves a note as `by`, either publishing or as a suggestion.
    pub(crate) async fn write(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        by: &Actor,
        mut input: Save,
        state: &str,
    ) -> Result<SaveResult, AppError> {
        let mut state = state.to_owned();
        let viewer = pageview::from().user_id;
        let mode = check_mode(&input.mode)?.to_owned();
        if let Some(t) = &input.title {
            input.title = Some(valid_page_title(t)?);
        }
        if (input.path.is_empty() || input.auto_path)
            && let Some(t) = &input.title
            && mode == MODE_CREATE
        {
            input.path = derived_note_path_in_folder(conn, ws, t, &input.folder).await?;
        }
        let mut path = valid_note_path(&input.path)?;
        let mut a = links::get_note_by_path(conn, ws, &path, viewer).await?;
        if let Some(id) = input.page_id {
            a = get_artifact(conn, ws, id, viewer).await?;
            match &a {
                Some(p) if p.r#type == "note" => {}
                _ => return Err(AppError::NotFound),
            }
            path = a.as_ref().and_then(|p| p.path.clone()).unwrap_or_default();
        }
        // Creating a private page may shadow a shared path without editing it.
        if let Some(cur) = &a
            && mode == MODE_CREATE
        {
            let mut desired_audience = input.audience.clone();
            if desired_audience.is_empty() && by.kind == "agent" {
                desired_audience = "agent".to_owned();
            }
            let (desired, _) = note_audience(&path, &desired_audience);
            if (cur.audience == "private") != (desired == "private") {
                a = None;
            }
        }
        // Saving to a renamed page's old path saves the page; creating there
        // makes a new page that takes the path over.
        if a.is_none() && mode != MODE_CREATE {
            a = links::find_note_by_alias(conn, ws, &path, viewer).await?;
            if let Some(p) = &a {
                path = p.path.clone().unwrap_or_default(); // writing to an old name writes to the renamed page
            }
        }
        let Some(found) = a else {
            let mut props = input.properties.clone().unwrap_or_default();
            if let Some(t) = &input.tags {
                props.insert("tags".into(), serde_json::json!(t));
            }
            if let Some(al) = &input.aliases {
                props.insert("aliases".into(), serde_json::json!(al));
            }
            let raw = normalize_properties(&props)?;
            let mut audience = input.audience.clone();
            if audience.is_empty() && by.kind == "agent" {
                audience = "agent".to_owned();
            }
            let a = self
                .artifacts
                .create_note_tx(
                    conn,
                    ws,
                    by,
                    &path,
                    &input.body,
                    &state,
                    Some(NoteMetadata {
                        title: input.title.clone().unwrap_or_default(),
                        properties: Some(raw),
                        audience,
                    }),
                )
                .await?;
            let mut a = get_artifact(conn, ws, a.id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            if a.audience == "private" {
                a = set_page_controls(conn, ws, a.id, viewer, true, false).await?;
            }
            let v = latest_version(conn, &a).await?;
            return Ok(SaveResult {
                note: a,
                version: v,
                created: true,
                state,
            });
        };
        if mode == MODE_CREATE && found.current_version_id.is_some() {
            return Err(AppError::invalid(
                "path",
                format!(
                    "a page called {:?} already exists; use mode replace or append",
                    found.path.clone().unwrap_or_default()
                ),
            ));
        }
        let mut a = lock_artifact(conn, ws, found.id, viewer)
            .await?
            .ok_or(AppError::NotFound)?;
        if !input.audience.is_empty() {
            let owner = if input.audience == "private" {
                viewer
            } else {
                None
            };
            a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
                "UPDATE artifacts SET audience=$1, owner_user_id=$2
WHERE id=$3 AND workspace_id=$4
 AND $5::uuid IS NOT NULL
 AND artifact_visible(audience, owner_user_id, $5::uuid)
RETURNING {ARTIFACT_COLUMNS}"
            )))
            .bind(&input.audience)
            .bind(owner)
            .bind(a.id)
            .bind(ws)
            .bind(viewer)
            .fetch_optional(&mut *conn)
            .await
            .map_err(|e| {
                if is_unique_violation(&e) {
                    AppError::conflict(
                        "Rename it first: a page at this audience already has that path",
                    )
                } else {
                    db(e)
                }
            })?
            .ok_or(AppError::NotFound)?;
        }
        if by.kind == "agent" && viewer.is_some() {
            if a.persona_paused {
                return Err(AppError::conflict("persona edits are paused on this page"));
            }
            state = if input.force_suggestion || !a.persona_direct {
                SUGGESTED.to_owned()
            } else {
                PUBLISHED.to_owned()
            };
        }
        let (cur, cur_id) = current(conn, &a).await?;
        if let (Some(base), Some(cid)) = (input.base_id, cur_id)
            && base != cid
        {
            return Err(AppError::conflict(
                "this page changed since you opened it; reload to see the latest version",
            ));
        }
        let mut old_props = Properties::new();
        if let Some(cid) = cur_id {
            let v = get_artifact_version(conn, ws, a.id, cid, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            old_props = decode_properties(&v.properties);
        }
        let old_raw = normalize_properties(&old_props).unwrap_or(Value::Null);
        let mut props = input.properties.clone().unwrap_or(old_props);
        if let Some(t) = &input.tags {
            props.insert("tags".into(), serde_json::json!(t));
        }
        if let Some(al) = &input.aliases {
            props.insert("aliases".into(), serde_json::json!(al));
        }
        let raw = normalize_properties(&props)?;

        if let Some(t) = &input.title
            && state == PUBLISHED
        {
            a = rename_note_title_tx(conn, a, t).await?;
        }
        let body = apply(&cur, &input.body, &mode);
        if body == cur && raw == old_raw && state == PUBLISHED {
            // Nothing changed: no empty version.
            return Ok(SaveResult {
                note: a,
                version: None,
                created: false,
                state,
            });
        }
        let r = artifacts::markdown(&body).await?;
        let v = artifacts::add_version_tx(
            conn,
            &a,
            r,
            by,
            &NewVersion {
                note: input.note.clone(),
                state: state.clone(),
                based_on: cur_id,
                properties: Some(raw),
                ..NewVersion::default()
            },
        )
        .await?;
        let a = get_artifact(conn, ws, a.id, viewer)
            .await?
            .ok_or(AppError::NotFound)?;
        Ok(SaveResult {
            note: a,
            version: Some(v),
            created: false,
            state,
        })
    }

    /// Publishes a person's edit directly (the lightweight wiki save: no
    /// "New version" ceremony).
    pub async fn save_as_user(
        &self,
        ws: Uuid,
        user: Uuid,
        input: Save,
    ) -> Result<SaveResult, AppError> {
        pageview::person(user, async {
            check_audience(&input.audience)?;
            let mut tx = self.begin(ws).await?;
            let res = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    input.clone(),
                    PUBLISHED,
                )
                .await?;
            tx.commit().await.map_err(db)?;
            if res.version.is_some()
                && !input.note.starts_with("Automation:")
                && !input.note.starts_with("Workflow:")
            {
                self.fire_page_saved(ws, user, &res, &input.note);
            }
            Ok(res)
        })
        .await
    }

    fn fire_page_saved(&self, ws: Uuid, user: Uuid, res: &SaveResult, note: &str) {
        let (Some(hook), Some(path), Some(v)) = (
            self.on_page_saved.clone(),
            res.note.path.clone(),
            res.version.as_ref(),
        ) else {
            return;
        };
        let props = decode_properties(&v.properties);
        let tags = string_list(props.get("tags")).unwrap_or_default();
        let ev = PageSavedEvent {
            workspace_id: ws,
            user_id: user,
            page_id: res.note.id,
            version_id: v.id,
            path,
            title: res.note.title.clone(),
            tags,
            note: note.to_owned(),
        };
        tokio::spawn(async move { hook(ev).await });
    }

    /// Moves a note to a new path. Links are stored by id so backlinks
    /// survive; the old path becomes an alias so `[[Old name]]` still resolves.
    pub async fn rename(&self, ws: Uuid, id: Uuid, new_path: &str) -> Result<Artifact, AppError> {
        let mut tx = self.begin(ws).await?;
        let a = rename_note(&mut tx, ws, id, new_path).await?;
        tx.commit().await.map_err(db)?;
        Ok(a)
    }

    /// Applies a move, title, properties and body together. Reading the
    /// unchanged body under the row lock prevents metadata-only saves from
    /// restoring a stale body, and a failed validation rolls the whole edit back.
    pub async fn update_as_user(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        mut input: Save,
        new_path: Option<&str>,
        body: Option<&str>,
    ) -> Result<SaveResult, AppError> {
        pageview::person(user, async {
            check_audience(&input.audience)?;
            let viewer = pageview::from().user_id;
            let mut tx = self.begin(ws).await?;
            let mut a = lock_artifact(&mut tx, ws, id, viewer)
                .await?
                .filter(|a| a.r#type == "note")
                .ok_or(AppError::NotFound)?;
            if let Some(p) = new_path {
                a = rename_note(&mut tx, ws, id, p).await?;
            }
            input.page_id = Some(a.id);
            input.path = a.path.clone().unwrap_or_default();
            input.body = match body {
                None => current(&mut tx, &a).await?.0,
                Some(b) => b.to_owned(),
            };
            let res = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    input.clone(),
                    PUBLISHED,
                )
                .await?;
            tx.commit().await.map_err(db)?;
            if res.version.is_some() {
                self.fire_page_saved(ws, user, &res, &input.note);
            }
            Ok(res)
        })
        .await
    }

    /// Saves a note as an agent, honouring `wiki:write`. The scope comes from
    /// the run's frozen definition when there is one.
    pub async fn agent_write(
        &self,
        agent: &Agent,
        scopes: &HashMap<String, Mode>,
        mut input: Save,
    ) -> Result<SaveResult, AppError> {
        if !input.audience.is_empty() || input.page_id.is_some() {
            return Err(AppError::invalid(
                "audience",
                "only a person can change audience",
            ));
        }
        let ws = agent.workspace_id;
        let viewer = pageview::from().user_id;
        if input.auto_path
            && let Some(t) = &input.title
        {
            input.path = input.folder.trim_matches('/').to_owned();
            if !input.path.is_empty() {
                input.path.push('/');
            }
            input.path.push_str(&note_segment(t));
        }
        let path = valid_note_path(&input.path)?;
        input.path = path.clone();
        let (mode, set) = mode_for(scopes.iter(), "wiki:write");
        let mut decision = decide(&agent.handle, &path, &mode, set);
        let lp = path.to_lowercase();
        if viewer.is_some() && !lp.starts_with("agents/") && !lp.starts_with("patterns/") {
            let mut c = self.pool.acquire().await.map_err(db)?;
            let mut page = links::get_note_by_path(&mut c, ws, &path, viewer).await?;
            if page.is_none() && input.mode != MODE_CREATE {
                page = links::find_note_by_alias(&mut c, ws, &path, viewer).await?;
            }
            if page.as_ref().is_none_or(|p| p.audience == "private") {
                decision = Decision::Direct;
            }
        }
        if input.force_suggestion && decision != Decision::Refuse {
            decision = Decision::Suggest;
        }
        let by = Actor {
            kind: "agent".into(),
            id: agent.id,
        };
        match decision {
            Decision::Refuse => {
                if lp.starts_with("agents/") {
                    return Err(AppError::invalid(
                        "path",
                        format!(
                            "you can only write under {} (your memory), not another agent's",
                            memory_root(&agent.handle)
                        ),
                    ));
                }
                Err(AppError::invalid(
                    "path",
                    format!(
                        "wiki:write is denied for you: write under {} instead",
                        memory_root(&agent.handle)
                    ),
                ))
            }
            Decision::Suggest => {
                let mut tx = self.begin(ws).await?;
                let res = self.write(&mut tx, ws, &by, input, SUGGESTED).await?;
                tx.commit().await.map_err(db)?;
                Ok(res)
            }
            Decision::Direct => {
                let mut tx = self.begin(ws).await?;
                let res = self.write(&mut tx, ws, &by, input, PUBLISHED).await?;
                self.add_to_index(&mut tx, agent, &res.note).await?;
                tx.commit().await.map_err(db)?;
                Ok(res)
            }
        }
    }

    /// Lists a new memory note on the agent's Memory page, creating the page
    /// the first time.
    async fn add_to_index(
        &self,
        conn: &mut PgConnection,
        agent: &Agent,
        note: &Artifact,
    ) -> Result<(), AppError> {
        let index = memory_index(&agent.handle);
        let Some(npath) = &note.path else {
            return Ok(());
        };
        if !npath
            .to_lowercase()
            .starts_with(&memory_root(&agent.handle).to_lowercase())
            || npath.eq_ignore_ascii_case(&index)
            || npath.to_lowercase() == index.to_lowercase()
        {
            return Ok(());
        }
        let by = Actor {
            kind: "agent".into(),
            id: agent.id,
        };
        let line = format!("- [[{npath}]]");
        let viewer = pageview::from().user_id;
        let Some(idx) = links::get_note_by_path(conn, agent.workspace_id, &index, viewer).await?
        else {
            let body = format!(
                "# {n}'s memory\n\nNotes {n} keeps while working: gotchas, decisions and dead ends worth remembering next time.\n\n{line}\n",
                n = agent.name
            );
            self.artifacts
                .create_note_tx(
                    conn,
                    agent.workspace_id,
                    &by,
                    &index,
                    &body,
                    PUBLISHED,
                    Some(NoteMetadata {
                        audience: "agent".into(),
                        ..NoteMetadata::default()
                    }),
                )
                .await?;
            return Ok(());
        };
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM knowledge_links WHERE source_kind = 'artifact' AND source_id = $1 AND target_id = $2)::bool",
        )
        .bind(idx.id)
        .bind(note.id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
        if linked {
            return Ok(());
        }
        self.write(
            conn,
            agent.workspace_id,
            &by,
            Save {
                path: index,
                body: line,
                mode: MODE_APPEND.into(),
                note: format!("Listed {}", links::title_of(npath)),
                ..Save::default()
            },
            PUBLISHED,
        )
        .await?;
        Ok(())
    }

    /// Accepts or rejects a suggested version. Accepting publishes it as the
    /// next version, even if the page moved on since (the UI warns).
    pub async fn decide_suggestion(
        &self,
        ws: Uuid,
        user: Uuid,
        version_id: Uuid,
        accept: bool,
    ) -> Result<Artifact, AppError> {
        pageview::person(user, async {
            let viewer = Some(user);
            let mut c = self.pool.acquire().await.map_err(db)?;
            let proposal = lock_suggestion(&mut c, ws, version_id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            drop(c);
            let changes: Vec<PageChange> =
                serde_json::from_value(proposal.changes.clone()).unwrap_or_default();
            if !changes.is_empty() {
                if proposal.state != SUGGESTED {
                    return Err(AppError::conflict("this suggestion was already reviewed"));
                }
                let mut c = self.pool.acquire().await.map_err(db)?;
                let original = get_artifact(&mut c, ws, proposal.artifact_id, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                drop(c);
                let decisions: Vec<ReviewDecision> = changes
                    .iter()
                    .filter(|c| c.state == "pending")
                    .map(|c| ReviewDecision {
                        index: c.index,
                        accept,
                        reason: String::new(),
                    })
                    .collect();
                self.resolve_changes(ws, user, proposal.artifact_id, version_id, &decisions)
                    .await?;
                let mut c = self.pool.acquire().await.map_err(db)?;
                let updated = get_artifact(&mut c, ws, proposal.artifact_id, viewer).await?;
                return Ok(updated.unwrap_or(original));
            }
            let mut tx = self.begin(ws).await?;
            let v = lock_suggestion(&mut tx, ws, version_id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            if v.state != SUGGESTED {
                return Err(AppError::conflict(format!(
                    "this suggestion was already {}",
                    v.state
                )));
            }
            let a = lock_artifact(&mut tx, ws, v.artifact_id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            if !accept {
                decide_version(&mut tx, v.id, REJECTED, Some(user)).await?;
                // A page that only ever existed as this suggestion goes away.
                if a.current_version_id.is_none() {
                    let rest = list_suggestions(&mut tx, ws, viewer, Some(a.id)).await?;
                    if rest.is_empty() {
                        delete_artifact(&mut tx, ws, a.id).await?;
                    }
                }
                tx.commit().await.map_err(db)?;
                return Ok(a);
            }
            let n: i32 = sqlx::query_scalar(
                "SELECT count(*)::int FROM artifact_versions WHERE artifact_id = $1 AND state = 'published' AND label <> 'suggestion'",
            )
            .bind(a.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query("UPDATE artifact_versions SET label = $2 WHERE id = $1")
                .bind(v.id)
                .bind(format!("v{}", n + 1))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            decide_version(&mut tx, v.id, PUBLISHED, Some(user)).await?;
            artifacts::publish(&mut tx, &a, &v).await?;
            let a = get_artifact(&mut tx, ws, a.id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            tx.commit().await.map_err(db)?;
            Ok(a)
        })
        .await
    }
}

fn check_audience(a: &str) -> Result<(), AppError> {
    if !a.is_empty() && a != "private" && a != "shared" && a != "agent" {
        return Err(AppError::invalid(
            "audience",
            "must be private, shared or agent",
        ));
    }
    Ok(())
}

/// `SetPageControls`.
pub(crate) async fn set_page_controls(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    viewer: Option<Uuid>,
    direct: bool,
    paused: bool,
) -> Result<Artifact, AppError> {
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "UPDATE artifacts SET persona_direct = $1, persona_paused = $2
WHERE id = $3 AND workspace_id = $4
AND artifact_visible(audience, owner_user_id, $5::uuid) RETURNING {ARTIFACT_COLUMNS}"
    )))
    .bind(direct)
    .bind(paused)
    .bind(id)
    .bind(ws)
    .bind(viewer)
    .fetch_optional(conn)
    .await
    .map_err(db)?
    .ok_or(AppError::NotFound)
}

/// The newest version of a page: its current one, else its last suggestion;
/// `None` when it has neither.
pub(crate) async fn latest_version(
    conn: &mut PgConnection,
    a: &Artifact,
) -> Result<Option<ArtifactVersion>, AppError> {
    let viewer = pageview::from().user_id;
    if let Some(cur) = a.current_version_id {
        return get_artifact_version(conn, a.workspace_id, a.id, cur, viewer).await;
    }
    let sugg = list_suggestions(conn, a.workspace_id, viewer, Some(a.id)).await?;
    let Some(last) = sugg.last() else {
        return Ok(None);
    };
    get_artifact_version(conn, a.workspace_id, a.id, last.id, viewer).await
}

// ------------------------------------------------------------ agent writes

/// An agent's namespace: `agents/<handle>/`.
pub fn memory_root(handle: &str) -> String {
    format!("agents/{handle}/")
}

/// The page listing an agent's notes.
pub fn memory_index(handle: &str) -> String {
    format!("{}Memory", memory_root(handle))
}

/// How an agent's write to a path is handled (§12.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Direct,
    Suggest,
    Refuse,
}

/// Applies §12.5: an agent's own namespace is always writable; another
/// agent's never is; everything else follows `wiki:write`. A definition that
/// doesn't mention `wiki:write` gets suggestions.
pub fn decide(handle: &str, path: &str, mode: &Mode, set: bool) -> Decision {
    let lp = path.to_lowercase();
    if lp.starts_with(&memory_root(handle).to_lowercase()) {
        return Decision::Direct;
    }
    if lp.starts_with("agents/") {
        return Decision::Refuse;
    }
    if !set {
        return Decision::Suggest;
    }
    match mode {
        Mode::Allowed => Decision::Direct,
        Mode::RequiresApproval => Decision::Suggest,
        _ => Decision::Refuse,
    }
}

// ------------------------------------------------------------ rename

/// Renames inside the caller's transaction (Go `renameNote`); the caller
/// holds the note-path lock.
pub(crate) async fn rename_note(
    conn: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    new_path: &str,
) -> Result<Artifact, AppError> {
    let viewer = pageview::from().user_id;
    let p = valid_note_path(new_path)?;
    let cur = lock_artifact(conn, ws, id, viewer)
        .await?
        .filter(|c| c.r#type == "note")
        .ok_or(AppError::NotFound)?;
    let cur_path = cur.path.clone().unwrap_or_default();
    if cur_path == p {
        return Ok(cur);
    }
    lock_paths(conn, ws).await?;
    let (audience, _) = note_audience(&p, &cur.audience);
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM artifacts a
 WHERE a.workspace_id=$1 AND a.type='note' AND lower(a.path)=lower($2)
 AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
 AND (($4::text='private' AND a.audience='private' AND a.owner_user_id=$3::uuid)
      OR ($4::text<>'private' AND a.audience<>'private'))
 AND ($5::uuid IS NULL OR a.id<>$5))::bool",
    )
    .bind(ws)
    .bind(&p)
    .bind(viewer)
    .bind(&audience)
    .bind(cur.id)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    if taken {
        return Err(AppError::invalid(
            "path",
            format!("a page called {p:?} already exists"),
        ));
    }
    if let Some(other) = links::find_note_by_alias(conn, ws, &p, viewer).await?
        && other.id != cur.id
        && ((other.audience == "private") == (cur.audience == "private"))
    {
        return Err(AppError::invalid(
            "path",
            format!("{p:?} is another page's alias"),
        ));
    }
    if cur_path.to_lowercase() != p.to_lowercase() {
        sqlx::query(
            "INSERT INTO artifact_aliases (workspace_id, artifact_id, path) VALUES ($1, $2, $3)
ON CONFLICT (artifact_id, path) DO UPDATE SET artifact_id = EXCLUDED.artifact_id, kind = 'moved', created_at = now()",
        )
        .bind(ws)
        .bind(cur.id)
        .bind(&cur_path)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    let a = sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "UPDATE artifacts SET path = $2, title = $3, audience = CASE WHEN lower($2::text) LIKE 'agents/%' OR lower($2::text) LIKE 'patterns/proposed/%' THEN 'agent' WHEN audience = 'agent' THEN 'shared' ELSE audience END WHERE id = $1 RETURNING {ARTIFACT_COLUMNS}"
    )))
    .bind(cur.id)
    .bind(&p)
    .bind(&cur.title)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    if let Some(user) = viewer {
        sqlx::query(
            "UPDATE chat_space_knowledge_links l
SET path = $1::text
FROM chat_spaces s
WHERE l.space_id = s.id
  AND s.workspace_id = $2
  AND s.user_id = $3
  AND l.kind = 'page'
  AND l.path = $4::text",
        )
        .bind(&p)
        .bind(ws)
        .bind(user)
        .bind(&cur_path)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    links::resolve_pending(conn, ws).await?;
    Ok(a)
}
