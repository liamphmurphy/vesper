//! Port of `server/internal/wiki/folders.go`.
//!
//! Folders aren't rows: a folder is the shared prefix of its pages' paths, as
//! in an Obsidian vault. Moving or deleting one acts on every page under it in
//! one transaction, so a clash part way through leaves nothing half-moved.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::Artifact;

use super::notes::rename_note;
use super::queries::{db, delete_artifact, lock_artifact};
use super::service::Service;
use crate::links::resolve::ARTIFACT_COLUMNS;

impl Service {
    /// Deletes a page the person can see, with its history. Links into it go
    /// back to unresolved, so `[[Name]]` stays in the text and reattaches if a
    /// page by that name is made again.
    pub async fn delete_page_as_user(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<(), AppError> {
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let a = lock_artifact(&mut tx, ws, id, Some(user))
                .await?
                .filter(|a| a.r#type == "note")
                .ok_or(AppError::NotFound)?;
            delete_page(&mut tx, &a).await?;
            tx.commit().await.map_err(db)
        })
        .await
    }

    /// Moves every page under `from` to the same place under `to`: renaming a
    /// folder is moving it beside itself. Each page keeps its old path as an
    /// alias, as a single rename does. It returns the pages it moved.
    pub async fn move_folder(
        &self,
        ws: Uuid,
        user: Uuid,
        from: &FolderScope,
        to: &str,
    ) -> Result<Vec<Uuid>, AppError> {
        self.move_folder_checked(ws, user, from, to, false).await
    }

    /// Moves a folder of the person's own pages for a persona in their chat.
    /// It moves nothing unless the persona may move every page in it (see
    /// [`persona_may_move`]).
    pub async fn move_folder_as_persona(
        &self,
        ws: Uuid,
        user: Uuid,
        from: &str,
        to: &str,
    ) -> Result<Vec<Uuid>, AppError> {
        persona_move_path("to", to)?;
        self.move_folder_checked(
            ws,
            user,
            &FolderScope {
                folder: from.to_owned(),
                agent: false,
            },
            to,
            true,
        )
        .await
    }

    /// Moves one page to a new path (folder and name) for a persona in the
    /// person's chat, under the same rules as [`Self::move_folder_as_persona`].
    pub async fn move_page_as_persona(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        to: &str,
    ) -> Result<Artifact, AppError> {
        persona_move_path("to", to)?;
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let cur = lock_artifact(&mut tx, ws, id, Some(user))
                .await?
                .filter(|a| a.r#type == "note")
                .ok_or(AppError::NotFound)?;
            persona_may_move(&cur)?;
            let a = rename_note(&mut tx, ws, id, to).await?;
            tx.commit().await.map_err(db)?;
            Ok(a)
        })
        .await
    }

    async fn move_folder_checked(
        &self,
        ws: Uuid,
        user: Uuid,
        from: &FolderScope,
        to: &str,
        check_persona: bool,
    ) -> Result<Vec<Uuid>, AppError> {
        let src = from.clean()?;
        let dst = to.trim().trim_matches('/').to_owned();
        if dst.is_empty() {
            return Err(AppError::invalid("to", "is required"));
        }
        if dst == src {
            return Ok(Vec::new());
        }
        if format!("{dst}/").starts_with(&format!("{src}/")) {
            return Err(AppError::invalid("to", "can't move a folder into itself"));
        }
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let pages = lock_notes_in_folder(&mut tx, ws, &src, Some(user), from.agent).await?;
            if pages.is_empty() {
                return Err(AppError::NotFound);
            }
            // Check them all first, so a refused page leaves the folder whole.
            if check_persona {
                for p in &pages {
                    persona_may_move(p)?;
                }
            }
            let mut moved = Vec::new();
            for p in &pages {
                let old = p.path.clone().unwrap_or_default();
                let suffix = old.strip_prefix(src.as_str()).unwrap_or(&old);
                rename_note(&mut tx, ws, p.id, &format!("{dst}{suffix}")).await?;
                moved.push(p.id);
            }
            sqlx::query(
                "UPDATE chat_space_knowledge_links l
SET path = CASE
  WHEN l.path = $1::text THEN $2::text
  ELSE $2::text || substring(l.path FROM length($1::text) + 1)
END
FROM chat_spaces s
WHERE l.space_id = s.id
  AND s.workspace_id = $3
  AND s.user_id = $4
  AND (l.path = $1::text OR l.path LIKE $1::text || '/%')",
            )
            .bind(&src)
            .bind(&dst)
            .bind(ws)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            Ok(moved)
        })
        .await
    }

    /// Deletes every page under a folder, as [`Self::delete_page_as_user`]
    /// does one. It returns the pages it deleted.
    pub async fn delete_folder(
        &self,
        ws: Uuid,
        user: Uuid,
        folder: &FolderScope,
    ) -> Result<Vec<Uuid>, AppError> {
        let src = folder.clean()?;
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let pages = lock_notes_in_folder(&mut tx, ws, &src, Some(user), folder.agent).await?;
            if pages.is_empty() {
                return Err(AppError::NotFound);
            }
            let mut deleted = Vec::new();
            for p in &pages {
                delete_page(&mut tx, p).await?;
                deleted.push(p.id);
            }
            tx.commit().await.map_err(db)?;
            Ok(deleted)
        })
        .await
    }
}

/// Unresolves links into a page, drops its own links, then deletes it.
pub(crate) async fn delete_page(conn: &mut PgConnection, a: &Artifact) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE knowledge_links SET target_kind = 'unresolved', target_id = NULL
WHERE workspace_id = $1 AND target_id = $2 AND target_kind IN ('artifact', 'section')",
    )
    .bind(a.workspace_id)
    .bind(a.id)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    sqlx::query("DELETE FROM knowledge_links WHERE source_kind = $1 AND source_id = $2")
        .bind("artifact")
        .bind(a.id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    delete_artifact(conn, a.workspace_id, a.id).await
}

/// `LockNotesInFolder`.
pub(crate) async fn lock_notes_in_folder(
    conn: &mut PgConnection,
    ws: Uuid,
    folder: &str,
    viewer: Option<Uuid>,
    agent: bool,
) -> Result<Vec<Artifact>, AppError> {
    let cols = ARTIFACT_COLUMNS
        .split(", ")
        .map(|c| format!("a.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query_as::<_, Artifact>(sqlx::AssertSqlSafe(format!(
        "SELECT {cols} FROM artifacts a
WHERE a.workspace_id = $1 AND a.type = 'note'
AND starts_with(a.path, $2::text || '/')
AND artifact_visible(a.audience, a.owner_user_id, $3::uuid)
AND (a.audience = 'agent') = $4::boolean
ORDER BY a.path
FOR UPDATE"
    )))
    .bind(ws)
    .bind(folder)
    .bind(viewer)
    .bind(agent)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// Picks the explorer view a folder belongs to: agent knowledge, or the
/// person's own pages. A folder action never reaches into the other.
#[derive(Debug, Clone, Default)]
pub struct FolderScope {
    pub folder: String,
    pub agent: bool,
}

impl FolderScope {
    pub(crate) fn clean(&self) -> Result<String, AppError> {
        let p = self.folder.trim().trim_matches('/').to_owned();
        if p.is_empty() {
            return Err(AppError::invalid("folder", "is required"));
        }
        Ok(p)
    }
}

/// Follows the page's persona controls. A move can't wait as a suggestion the
/// way an edit does, so only a page whose persona changes apply at once can be
/// moved; the person moves the rest from the explorer.
pub(crate) fn persona_may_move(a: &Artifact) -> Result<(), AppError> {
    persona_may(a, "move", "moved")
}

/// [`persona_may_move`] for any action that can't wait for review (move,
/// delete, file), naming the action in its refusal.
pub(crate) fn persona_may(a: &Artifact, verb: &str, done: &str) -> Result<(), AppError> {
    let path = a.path.clone().unwrap_or_default();
    if a.audience == "agent" || persona_move_path("from", &path).is_err() {
        return Err(AppError::invalid(
            "from",
            format!("{path:?} is agent knowledge, which personas don't {verb}"),
        ));
    }
    if a.persona_paused {
        return Err(AppError::conflict(format!(
            "persona edits are paused on {path:?}, so it wasn't {done}"
        )));
    }
    if !a.persona_direct {
        return Err(AppError::conflict(format!(
            "persona changes to {path:?} wait for review, so it can't be {done} by a persona; ask the person to {verb} it in the Knowledge app"
        )));
    }
    Ok(())
}

/// Keeps persona moves out of agent memory and team patterns, where a path
/// decides who may read and write the page.
pub(crate) fn persona_move_path(field: &str, path: &str) -> Result<(), AppError> {
    let p = path.trim().trim_matches('/').to_lowercase();
    if p == "agents" || p == "patterns" || p.starts_with("agents/") || p.starts_with("patterns/") {
        return Err(AppError::invalid(
            field,
            "personas can't move pages into or out of agents/ or patterns/",
        ));
    }
    Ok(())
}
