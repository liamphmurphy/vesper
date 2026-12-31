//! Owner consent for background work. Ordinary bounded goals bypass this module.
use super::{Service, chat_interrupt::stop_chat_turn};
use crate::store::{chat as qc, goal_wakes as qw};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

#[derive(Serialize)]
pub struct WispSettings {
    pub enabled: bool,
    pub auto_release: bool,
    pub revision: i64,
}

pub(super) fn disabled() -> AppError {
    AppError::conflict(
        "wisps_disabled: Enable Background Tasks in Settings → Personal → Background Tasks.",
    )
}

pub(super) async fn require_permission(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<(), AppError> {
    if !qw::lock_wisp_permission(conn, chat_id)
        .await
        .map_err(AppError::internal)?
    {
        return Err(disabled());
    }
    Ok(())
}

impl Service {
    pub async fn wisp_settings(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<WispSettings, AppError> {
        let (enabled, revision, auto_release) =
            qw::wisp_settings(&self.pool, workspace_id, user_id)
                .await
                .map_err(AppError::internal)?;
        Ok(WispSettings {
            enabled,
            revision,
            auto_release,
        })
    }

    pub async fn update_wisp_settings(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        enabled: bool,
        revision: i64,
    ) -> Result<WispSettings, AppError> {
        self.set_wisp_permissions(workspace_id, user_id, enabled, revision, false)
            .await
    }

    pub async fn set_wisp_permissions(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        enabled: bool,
        revision: i64,
        auto_release: bool,
    ) -> Result<WispSettings, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        if auto_release {
            let prior_enabled: bool = sqlx::query_scalar(
                "SELECT enabled FROM wisp_settings WHERE workspace_id=$1 AND user_id=$2 FOR UPDATE",
            )
            .bind(workspace_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?
            .unwrap_or(false);
            if !enabled || !prior_enabled {
                return Err(disabled());
            }
        }
        let next = qw::change_wisp_settings(&mut *tx, workspace_id, user_id, enabled, revision)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(|| AppError::conflict("Wisps settings changed. Reload and try again."))?;

        if auto_release {
            sqlx::query(
                "UPDATE wisp_settings SET auto_release=true WHERE workspace_id=$1 AND user_id=$2",
            )
            .bind(workspace_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        }
        // A first opt-in may follow an upgrade or import. Never silently
        // start old goals or deliver their queued work on that first opt-in.
        if !enabled || revision == 0 {
            super::wisp_drafts::revoke(&mut tx, workspace_id, user_id)
                .await
                .map_err(AppError::internal)?;
            crate::store::goals::supersede_wisp_proposals(&mut *tx, workspace_id, user_id)
                .await
                .map_err(AppError::internal)?;
            for (id, chat_id) in qw::lock_owner_wisps(&mut *tx, workspace_id, user_id)
                .await
                .map_err(AppError::internal)?
            {
                let chat = qc::lock_chat_session(&mut *tx, chat_id, workspace_id)
                    .await
                    .map_err(AppError::internal)?
                    .ok_or(AppError::NotFound)?;
                if let Some(run_id) = chat.current_run_id
                    && qw::has_open_wisp_turn(&mut *tx, id, run_id)
                        .await
                        .map_err(AppError::internal)?
                {
                    stop_chat_turn(&mut tx, chat).await?;
                }
                qw::park_disabled_wisp(&mut tx, id)
                    .await
                    .map_err(AppError::internal)?;
            }
        }
        tx.commit().await.map_err(AppError::internal)?;
        Ok(WispSettings {
            enabled,
            revision: next,
            auto_release,
        })
    }
}
