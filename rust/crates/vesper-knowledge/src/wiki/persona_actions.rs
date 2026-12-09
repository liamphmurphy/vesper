//! Port of `server/internal/wiki/persona_actions.go`: persona versions of the
//! explorer's destructive actions. Like a move, a delete or a filed capture
//! can't wait as a suggestion, so they follow the same rule
//! (`persona_may_move`): only pages whose persona changes apply at once,
//! never paused, review-first or agent pages. The person does the rest in the
//! Knowledge app.

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::{Agent, Artifact};

use super::capture::links_title;
use super::folders::{
    FolderScope, delete_page, lock_notes_in_folder, persona_may, persona_move_path,
};
use super::notes::{Save, SaveResult, current};
use super::pages::open_page;
use super::queries::{db, list_page_reviews, lock_artifact};
use super::service::Service;
use crate::artifacts::{Actor, PUBLISHED};

impl Service {
    /// Deletes one of the person's pages, with its history, for a persona in
    /// their chat.
    pub async fn delete_page_as_persona(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Artifact, AppError> {
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let a = lock_persona_page(&mut tx, ws, user, id).await?;
            persona_may(&a, "delete", "deleted")?;
            delete_page(&mut tx, &a).await?;
            tx.commit().await.map_err(db)?;
            Ok(a)
        })
        .await
    }

    /// Deletes every page under one of the person's folders. It deletes
    /// nothing unless the persona may delete every page in it.
    pub async fn delete_folder_as_persona(
        &self,
        ws: Uuid,
        user: Uuid,
        folder: &str,
    ) -> Result<Vec<Uuid>, AppError> {
        let src = FolderScope {
            folder: folder.to_owned(),
            agent: false,
        }
        .clean()?;
        persona_move_path("folder", &src)?;
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let pages = lock_notes_in_folder(&mut tx, ws, &src, Some(user), false).await?;
            if pages.is_empty() {
                return Err(AppError::NotFound);
            }
            // Check them all first, so one refused page leaves the folder whole.
            for p in &pages {
                persona_may(p, "delete", "deleted")?;
            }
            let mut deleted = Vec::with_capacity(pages.len());
            for p in &pages {
                delete_page(&mut tx, p).await?;
                deleted.push(p.id);
            }
            tx.commit().await.map_err(db)?;
            Ok(deleted)
        })
        .await
    }

    /// Files an inbox capture for a persona: into a folder, or merged into the
    /// end of another page and then deleted. Both pages must take the
    /// persona's changes at once, and the merge is the persona's version of the
    /// target, left for the person to review afterwards.
    pub async fn file_capture_as_persona(
        &self,
        ws: Uuid,
        user: Uuid,
        agent: &Agent,
        id: Uuid,
        folder: &str,
        merge: Option<Uuid>,
    ) -> Result<SaveResult, AppError> {
        let Some(merge) = merge else {
            let folder = folder.trim().trim_matches('/').to_owned();
            if folder.is_empty() {
                return Err(AppError::invalid(
                    "folder",
                    "give a folder to file it in, or a page to merge it into",
                ));
            }
            let p = pageview::person(user, async {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                open_page(&mut conn, ws, &id.to_string()).await
            })
            .await?
            .0;
            let to = format!("{folder}/{}", links_title(p.path.as_deref().unwrap_or("")));
            let a = self.move_page_as_persona(ws, user, p.id, &to).await?;
            return Ok(SaveResult {
                note: a,
                version: None,
                created: false,
                state: String::new(),
            });
        };
        if merge == id {
            return Err(AppError::invalid(
                "merge",
                "cannot merge a page into itself",
            ));
        }
        pageview::person(user, async {
            let mut tx = self.begin(ws).await?;
            let source = lock_persona_page(&mut tx, ws, user, id).await?;
            let target = lock_persona_page(&mut tx, ws, user, merge).await?;
            for p in [&source, &target] {
                persona_may(p, "file", "filed")?;
            }
            if source.audience != target.audience {
                return Err(AppError::invalid(
                    "merge",
                    "pages must have the same audience; share explicitly before merging",
                ));
            }
            if !list_page_reviews(&mut tx, ws, id, Some(user)).await?.is_empty() {
                return Err(AppError::conflict(
                    "the capture has changes waiting for review; the person reviews them before it's merged",
                ));
            }
            let (source_body, _) = current(&mut tx, &source).await?;
            let (target_body, target_version) = current(&mut tx, &target).await?;
            let out = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "agent".into(),
                        id: agent.id,
                    },
                    Save {
                        path: target.path.clone().unwrap_or_default(),
                        body: format!("{target_body}\n\n{source_body}"),
                        base_id: target_version,
                        note: format!("Merged capture: {}", source.title),
                        ..Save::default()
                    },
                    PUBLISHED,
                )
                .await?;
            delete_page(&mut tx, &source).await?;
            tx.commit().await.map_err(db)?;
            Ok(out)
        })
        .await
    }
}

async fn lock_persona_page(
    conn: &mut sqlx::PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<Artifact, AppError> {
    lock_artifact(conn, ws, id, Some(user))
        .await?
        .filter(|a| a.r#type == "note")
        .ok_or(AppError::NotFound)
}
