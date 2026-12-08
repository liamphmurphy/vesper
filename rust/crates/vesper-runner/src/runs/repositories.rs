//! Attaching a repository checkout to a chat. Port of
//! `server/internal/runs/repositories.go`.

use std::sync::Arc;

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{chat_caps, lock_chat, one};
use crate::repositories::{self as repos, Owner};
use crate::store::models::ChatSession;

/// The most repositories one chat attaches.
const MAX_CHAT_REPOSITORIES: usize = 50;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The conflicts that stop a chat selecting a repository, checked again once
/// the (credential-backed) name lookup is done.
async fn check_can_code(conn: &mut PgConnection, chat: &ChatSession) -> Result<(), AppError> {
    if !chat_caps(conn, chat).await?.code {
        return Err(AppError::conflict("this persona cannot write code"));
    }
    Ok(())
}

impl Service {
    /// The repository catalog: [`Service::repository_catalog`], else one over
    /// the service's pool and secrets.
    pub fn repositories(&self) -> Arc<repos::Service> {
        match &self.repository_catalog {
            Some(r) => Arc::clone(r),
            None => Arc::new(repos::Service::new(self.pool.clone(), self.secrets.clone())),
        }
    }

    /// Attaches a checkout without replacing the conversation. Browser
    /// changes during a turn are queued; a tool call explicitly selects a
    /// repository for the running agent and may take effect immediately.
    pub async fn set_chat_repository(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        requested: &str,
        from_run: Option<Uuid>,
    ) -> Result<ChatSession, AppError> {
        // Check ownership and coding before any credential-backed name lookup.
        {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let chat = lock_chat(&mut tx, ws, user, id).await?;
            check_can_code(&mut tx, &chat).await?;
            if chat.archived {
                return Err(AppError::conflict(
                    "restore the chat before selecting a repository",
                ));
            }
            tx.commit().await.map_err(db)?;
        }
        let mut url = self
            .repositories()
            .resolve(
                Owner {
                    workspace_id: ws,
                    user_id: user,
                },
                requested,
            )
            .await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        check_can_code(&mut tx, &chat).await?;
        if let Some(run) = from_run
            && (chat.current_run_id != Some(run) || chat.state != "running")
        {
            return Err(AppError::conflict(
                "this run is no longer answering the chat",
            ));
        }
        // ChatRepositories (repositories.sql).
        let attached: Vec<String> = sqlx::query_scalar(
            "SELECT repo_url FROM chat_repositories WHERE chat_id = $1 ORDER BY directory",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        for repo_url in &attached {
            if repos::canonical(repo_url).is_ok_and(|c| c == url) {
                url = repo_url.clone();
                break;
            }
        }
        if attached.len() >= MAX_CHAT_REPOSITORIES && !attached.contains(&url) {
            return Err(AppError::conflict(
                "a chat can attach at most 50 repositories",
            ));
        }
        // AttachChatRepository (repositories.sql).
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
             ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url RETURNING *",
        )
        .bind(id)
        .bind(&url)
        .bind(repos::directory(&url))
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        let out = if chat.state == "running" && from_run.is_none() {
            // QueueChatRepository (repositories.sql).
            one(sqlx::query_as(
                "UPDATE chat_sessions SET pending_repo_url = $2, revision = revision + 1, updated_at = now() WHERE id = $1 RETURNING *",
            )
            .bind(id)
            .bind(&url)
            .fetch_optional(&mut *tx)
            .await)?
        } else {
            if from_run.is_none() {
                // ClearPendingChatRepository (repositories.sql).
                sqlx::query("UPDATE chat_sessions SET pending_repo_url = NULL WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
            // ActivateChatRepository (repositories.sql).
            one(sqlx::query_as(
                "UPDATE chat_sessions SET repo_url = r.repo_url, work_branches = r.work_branches, revision = revision + 1, updated_at = now()
                 FROM chat_repositories r WHERE chat_sessions.id = $1 AND r.chat_id = chat_sessions.id AND r.repo_url = $2
                 RETURNING chat_sessions.*",
            )
            .bind(id)
            .bind(&url)
            .fetch_optional(&mut *tx)
            .await)?
        };
        tx.commit().await.map_err(db)?;
        Ok(out)
    }
}

#[cfg(test)]
#[path = "repositories_tests.rs"]
mod tests;
