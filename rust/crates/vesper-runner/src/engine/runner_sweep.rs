//! Periodic sweeps: idle chat segments, workspaces of ended runs, and
//! garbage collection. Port of `server/internal/runner/runner_sweep.go`.
//!
//! Partial port: Go's `sweepDeckBlobs` needs the unported `slides` package
//! and is left out.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;

use super::execution::Ctx;
use super::runner_lifecycle::Runner;
use crate::store::{chat as qc, runner as qr};

/// How long a temporary chat may sit idle before the sweep deletes it.
pub const TEMPORARY_CHAT_TTL: Duration = Duration::from_secs(24 * 3600);

/// How long an upload may sit unsent (or detached by its chat's deletion)
/// before the sweep deletes it and its object.
pub const STALE_CHAT_ATTACHMENT_AGE: Duration = Duration::from_secs(24 * 3600);

/// How long a fetched link preview is kept. A reply opened after that just
/// fetches its card again.
pub const STALE_LINK_PREVIEW_AGE: Duration = Duration::from_secs(90 * 24 * 3600);

fn ago(d: Duration) -> chrono::DateTime<Utc> {
    Utc::now() - chrono::Duration::from_std(d).unwrap_or(chrono::Duration::zero())
}

impl Runner {
    /// Ends idle chat segments, removes workspaces of runs that ended
    /// between turns, and runs the periodic garbage-collection passes.
    pub async fn sweep(self: &Arc<Self>, ctx: &Ctx) {
        Box::pin(self.sweep_fast(ctx)).await;
        Box::pin(self.sweep_gc(ctx)).await;
    }

    /// State transitions and workspace cleanup that should settle within a
    /// minute even if a notification was missed.
    pub async fn sweep_fast(&self, ctx: &Ctx) {
        Box::pin(self.sweep_workspaces(ctx)).await;
        // Go's deferred passes, last deferred first.
        Box::pin(self.process_skill_mining(ctx)).await;
        Box::pin(self.process_mail_triage(ctx, Utc::now())).await;
        Box::pin(self.advance_workflows(ctx)).await;
        Box::pin(self.advance_research(ctx)).await;
        Box::pin(self.advance_learning(ctx)).await;
        Box::pin(self.sweep_playgrounds(ctx)).await;
    }

    async fn sweep_workspaces(&self, ctx: &Ctx) {
        self.expire_idle_chats(ctx).await;
        let skip = self
            .other_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Ok(ids) = qr::ended_runs_with_workspace(&self.pool, &skip).await else {
            return;
        };
        for id in ids {
            // Only the backend holding a workspace can save and remove it.
            if let Ok(false) = self
                .backend
                .has_workspace(&ctx.cancel, &id.to_string())
                .await
            {
                self.other_backend
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(id);
                continue;
            }
            self.warm_sessions.evict(id).await;
            self.cleanup(ctx, id).await;
        }
    }

    /// Low-frequency garbage collection (24h–90d TTLs) and periodic
    /// conversation-starter refreshes.
    pub async fn sweep_gc(self: &Arc<Self>, ctx: &Ctx) {
        Box::pin(self.refresh_chat_suggestions(ctx, Utc::now())).await;
        // Go's deferred passes, last deferred first.
        Box::pin(self.prune_nix_cache_lru(ctx)).await;
        Box::pin(self.refresh_nixpkgs_pins(ctx)).await;
        Box::pin(self.sweep_link_previews(ctx)).await;
        Box::pin(self.sweep_chat_videos(ctx)).await;
        Box::pin(self.sweep_temporary_chats(ctx)).await;
        Box::pin(self.sweep_chat_attachments(ctx)).await;
    }

    /// Deletes a batch of temporary chats idle for [`TEMPORARY_CHAT_TTL`].
    /// Deleting goes through `runs::Service` so a chat is removed exactly as
    /// the person deleting it would.
    pub async fn sweep_temporary_chats(&self, ctx: &Ctx) {
        let Some(svc) = &self.scheduled else { return };
        let cutoff = ago(TEMPORARY_CHAT_TTL);
        let rows = match qc::expired_temporary_chats(&self.pool, Some(cutoff), 50).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "sweep temporary chats");
                return;
            }
        };
        for row in rows {
            if ctx.is_cancelled() {
                return;
            }
            if let Err(err) = svc
                .delete_idle_temporary_chat(row.workspace_id, row.id, cutoff)
                .await
            {
                tracing::warn!(chat = %row.id, %err, "delete temporary chat");
            }
        }
    }

    /// Deletes a batch of stale uploads: the rows first, so one can't be
    /// bound to a message after its object is gone. An object whose delete
    /// fails is logged and left behind.
    pub async fn sweep_chat_attachments(&self, _ctx: &Ctx) {
        let Some(store) = &self.attachments else {
            return;
        };
        let cutoff = ago(STALE_CHAT_ATTACHMENT_AGE);
        let keys = match qc::delete_stale_chat_attachments(&self.pool, cutoff, 200).await {
            Ok(keys) => keys,
            Err(err) => {
                tracing::warn!(%err, "sweep chat attachments");
                return;
            }
        };
        for k in keys {
            if let Err(err) = store.delete(&self.cfg.attachment_bucket, &k).await {
                tracing::warn!(key = %k, %err, "delete chat attachment object");
            }
        }
    }

    /// Removes a batch of videos whose chat was deleted, with the objects
    /// only they held (their frames, and their video unless the Library
    /// keeps it), and the same for generated audio.
    pub async fn sweep_chat_videos(&self, _ctx: &Ctx) {
        let Some(store) = &self.attachments else {
            return;
        };
        let mut keys = match qr::delete_detached_chat_video_jobs(&self.pool, 50).await {
            Ok(keys) => keys,
            Err(err) => {
                tracing::warn!(%err, "sweep chat videos");
                return;
            }
        };
        match qr::delete_detached_chat_audio_jobs(&self.pool, 50).await {
            Ok(audio) => keys.extend(audio),
            Err(err) => tracing::warn!(%err, "sweep chat audio"),
        }
        for k in keys {
            if let Err(err) = store.delete(&self.cfg.attachment_bucket, &k).await {
                tracing::warn!(key = %k, %err, "delete chat video object");
            }
        }
    }

    /// Retires a batch of old link previews and their images.
    pub async fn sweep_link_previews(&self, _ctx: &Ctx) {
        let Some(store) = &self.attachments else {
            return;
        };
        let before = ago(STALE_LINK_PREVIEW_AGE);
        let keys = match qr::delete_stale_link_previews(&self.pool, before, 100).await {
            Ok(keys) => keys,
            Err(err) => {
                tracing::warn!(%err, "sweep link previews");
                return;
            }
        };
        for k in keys.into_iter().filter(|k| !k.is_empty()) {
            if let Err(err) = store.delete(&self.cfg.attachment_bucket, &k).await {
                tracing::warn!(key = %k, %err, "delete link preview object");
            }
        }
    }
}
