//! Periodic sweeps: idle chat segments, workspaces of ended runs, and garbage collection.
//!
//! Sweeping design image blobs runs in the server's `AppWorkers` blob GC instead
//! (`bins/vesper/src/workers.rs`), next to `vesper-knowledge`'s design images.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use uuid::Uuid;

use super::execution::Ctx;
use super::runner_lifecycle::Runner;
use super::storage::{
    DEFAULT_CHECKPOINT_RETRY_TTL, DEFAULT_FAILED_WORKSPACE_TTL, ORPHAN_DIR_GRACE,
};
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
        // Deferred passes, last deferred first. Skill mining is not
        // run here: `AppWorkers` claims those jobs and dispatches them to
        // Node Link runners.
        Box::pin(self.process_mail_triage(ctx, Utc::now())).await;
        if self.workflows.is_some() || self.scheduled.is_some() {
            Box::pin(self.advance_workflows(ctx)).await;
            Box::pin(self.advance_research(ctx)).await;
            Box::pin(self.advance_learning(ctx)).await;
        }
        Box::pin(self.sweep_playgrounds(ctx)).await;
    }

    pub async fn sweep_workspaces(&self, ctx: &Ctx) {
        self.expire_idle_chats(ctx).await;
        self.sweep_ended_workspaces(ctx).await;
    }

    /// Checkpoints and removes the workspaces of ended runs this runner's
    /// backend holds.
    pub async fn sweep_ended_workspaces(&self, ctx: &Ctx) {
        let skip = self
            .other_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let failed_ttl = self
            .cfg
            .failed_workspace_ttl
            .unwrap_or(DEFAULT_FAILED_WORKSPACE_TTL);
        let failed_before = (!failed_ttl.is_zero()).then(|| ago(failed_ttl));
        let ckpt_retry_ttl = self
            .cfg
            .checkpoint_retry_ttl
            .unwrap_or(DEFAULT_CHECKPOINT_RETRY_TTL);
        let checkpoint_abandon_before = (!ckpt_retry_ttl.is_zero()).then(|| ago(ckpt_retry_ttl));
        // With storage to list, only runs whose directory is on this host are
        // candidates: Node Link runs never set `runs.workspace_volume`, so
        // nothing else bounds the query to workspaces that still exist.
        let rows = match self.caps.storage.clone() {
            Some(storage) => {
                let on_disk: Vec<Uuid> =
                    match tokio::task::spawn_blocking(move || storage.list_run_dirs()).await {
                        Ok(Ok(entries)) => entries
                            .iter()
                            .filter(|e| !e.active)
                            .filter_map(|e| Uuid::parse_str(&e.name).ok())
                            .collect(),
                        _ => return,
                    };
                if on_disk.is_empty() {
                    return;
                }
                qr::ended_runs_with_workspace_on_disk(
                    &self.pool,
                    &skip,
                    &on_disk,
                    failed_before,
                    checkpoint_abandon_before,
                )
                .await
            }
            None => match self.backend.list_workspaces(&ctx.cancel).await {
                Ok(Some(names)) => {
                    let on_disk: Vec<Uuid> = names
                        .iter()
                        .filter_map(|n| Uuid::parse_str(n).ok())
                        .collect();
                    if on_disk.is_empty() {
                        return;
                    }
                    qr::ended_runs_with_workspace_on_disk(
                        &self.pool,
                        &skip,
                        &on_disk,
                        failed_before,
                        checkpoint_abandon_before,
                    )
                    .await
                }
                Ok(None) => {
                    qr::ended_runs_with_workspace_policy(
                        &self.pool,
                        &skip,
                        failed_before,
                        checkpoint_abandon_before,
                    )
                    .await
                }
                Err(err) => {
                    tracing::warn!(%err, "list workspaces for sweep");
                    return;
                }
            },
        };
        let Ok(rows) = rows else {
            return;
        };
        for row in rows {
            if ctx.is_cancelled() {
                return;
            }
            let id = row.id;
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
            self.cleanup_with_policy(ctx, id, row.checkpoint_abandoned)
                .await;
        }
    }

    /// The minute pass of [`Runner::run_host_sweeps`]: ends idle chat
    /// segments, then checkpoints and removes the workspaces of ended runs
    /// held on this host.
    pub async fn sweep_host_fast(&self, ctx: &Ctx) {
        Box::pin(self.sweep_workspaces(ctx)).await;
    }

    /// The ten-minute pass of [`Runner::run_host_sweeps`]: reaps run
    /// directories Postgres no longer knows, holds `runs/` to its disk budget
    /// (`RUNNER_MAX_RUNS_DISK_GB`), and trims the Nix cache.
    pub async fn sweep_host_gc(&self, ctx: &Ctx) {
        Box::pin(self.sweep_orphan_run_dirs(ctx)).await;
        Box::pin(self.enforce_runs_disk_budget(ctx)).await;
        Box::pin(self.prune_nix_cache_lru(ctx)).await;
    }

    /// Low-frequency garbage collection (24h–90d TTLs) and periodic
    /// conversation-starter refreshes.
    pub async fn sweep_gc(self: &Arc<Self>, ctx: &Ctx) {
        Box::pin(self.refresh_chat_suggestions(ctx, Utc::now())).await;
        // Deferred passes, last deferred first.
        Box::pin(self.sweep_orphan_run_dirs(ctx)).await;
        Box::pin(self.enforce_runs_disk_budget(ctx)).await;
        Box::pin(self.prune_nix_cache_lru(ctx)).await;
        Box::pin(self.sweep_stale_lfs_staging(ctx)).await;
        Box::pin(self.refresh_nixpkgs_pins(ctx)).await;
        if self.workflows.is_some() || self.scheduled.is_some() {
            Box::pin(self.sweep_link_previews(ctx)).await;
            Box::pin(self.sweep_chat_videos(ctx)).await;
            Box::pin(self.sweep_temporary_chats(ctx)).await;
            Box::pin(self.sweep_chat_attachments(ctx)).await;
        }
    }

    /// Reconciles `StateDir/runs/` against Postgres and reaps orphaned run
    /// directories plus stale `StateDir/spares/` directories.
    pub async fn sweep_orphan_run_dirs(&self, ctx: &Ctx) {
        self.sweep_orphan_run_dirs_with_grace(ctx, ORPHAN_DIR_GRACE)
            .await;
    }

    /// Like [`Runner::sweep_orphan_run_dirs`], with a configurable orphan grace
    /// window (primarily for deterministic tests).
    pub async fn sweep_orphan_run_dirs_with_grace(&self, ctx: &Ctx, grace: Duration) {
        let Some(storage) = self.caps.storage.clone() else {
            return;
        };
        let storage_for_list = Arc::clone(&storage);
        let entries =
            match tokio::task::spawn_blocking(move || storage_for_list.list_run_dirs()).await {
                Ok(Ok(entries)) => entries,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "list run directories for orphan sweep");
                    return;
                }
                Err(err) => {
                    tracing::warn!(%err, "join list_run_dirs");
                    return;
                }
            };

        let mut parsed_ids = Vec::new();
        for entry in &entries {
            if let Ok(id) = Uuid::parse_str(&entry.name) {
                parsed_ids.push(id);
            }
        }
        let states_by_id: HashMap<Uuid, qr::RunDiskState> =
            match qr::get_run_disk_states(&self.pool, &parsed_ids).await {
                Ok(rows) => rows.into_iter().map(|r| (r.id, r)).collect(),
                Err(err) => {
                    tracing::warn!(%err, "query run disk states for orphan sweep");
                    return;
                }
            };

        let now = SystemTime::now();
        let mut freed_total = 0u64;
        let mut reaped_count = 0usize;

        for entry in entries {
            if ctx.is_cancelled() {
                return;
            }
            if entry.active {
                continue;
            }
            let age = now.duration_since(entry.modified).unwrap_or(Duration::ZERO);
            let should_reap = match Uuid::parse_str(&entry.name) {
                Ok(id) => match states_by_id.get(&id) {
                    // No matching DB row (deleted or crashed mid-setup): reap
                    // once past grace window.
                    None => age >= grace,
                    // A run Postgres still knows is left to `sweep_workspaces`
                    // and the disk budget, which checkpoint before removing.
                    // `workspace_volume IS NULL` no longer means "already
                    // cleaned": Node Link runs never set it, so a failed run's
                    // unpushed work would be deleted here.
                    Some(_) => false,
                },
                // Non-UUID stray directory under runs/: reap once past grace.
                Err(_) => age >= grace,
            };
            if !should_reap {
                continue;
            }
            let st_rm = Arc::clone(&storage);
            let name = entry.name.clone();
            match tokio::task::spawn_blocking(move || st_rm.remove_orphan_run_dir(&name)).await {
                Ok(Ok(freed)) => {
                    freed_total = freed_total.saturating_add(freed);
                    reaped_count += 1;
                }
                Ok(Err(err)) => {
                    tracing::warn!(dir = %entry.name, %err, "reap orphan run directory");
                }
                Err(err) => {
                    tracing::warn!(dir = %entry.name, %err, "join remove_orphan_run_dir");
                }
            }
        }

        let st_spares = Arc::clone(&storage);
        if let Ok(Ok((spares_freed, spares_removed))) =
            tokio::task::spawn_blocking(move || st_spares.reap_stale_spares(grace)).await
            && spares_removed > 0
        {
            freed_total = freed_total.saturating_add(spares_freed);
            reaped_count += spares_removed;
            tracing::info!(
                removed = spares_removed,
                freed_bytes = spares_freed,
                "reaped stale spare VM directories"
            );
        }

        let st_desktops = Arc::clone(&storage);
        if let Ok(Ok((dt_freed, dt_removed))) =
            tokio::task::spawn_blocking(move || st_desktops.reap_stale_desktop_artifacts(grace))
                .await
            && dt_removed > 0
        {
            freed_total = freed_total.saturating_add(dt_freed);
            reaped_count += dt_removed;
            tracing::info!(
                removed = dt_removed,
                freed_bytes = dt_freed,
                "reaped stale desktop VM temp artifacts"
            );
        }

        if reaped_count > 0 {
            tracing::info!(
                reaped = reaped_count,
                freed_bytes = freed_total,
                "reaped orphaned runner directories"
            );
            self.heartbeat(ctx).await;
        }
    }

    /// Enforces `RUNNER_MAX_RUNS_DISK_GB` across `StateDir/runs/` and
    /// `StateDir/desktop-playgrounds/` by evicting idle storage in priority
    /// order while never touching active running turns or desktops:
    /// 1. Legacy `runs/<id>/macos/` subdirectories (oldest first)
    /// 2. Idle `mac-sandbox` per-run staging dirs (oldest first)
    /// 3. Idle ephemeral `desktop-playgrounds/` overlays (oldest first)
    /// 4. Oldest idle chat workspaces (cleanly expiring their segment)
    /// 5. Oldest failed/cancelled workspaces
    pub async fn enforce_runs_disk_budget(&self, ctx: &Ctx) {
        let budget = self.max_runs_disk_bytes();
        if budget == 0 {
            return;
        }
        let Some(storage) = self.caps.storage.clone() else {
            return;
        };

        let st_list = Arc::clone(&storage);
        let mut run_dirs = match tokio::task::spawn_blocking(move || st_list.list_run_dirs()).await
        {
            Ok(Ok(entries)) => entries,
            _ => return,
        };
        let st_pg = Arc::clone(&storage);
        let mut desktop_pg_dirs =
            match tokio::task::spawn_blocking(move || st_pg.list_desktop_playground_dirs()).await {
                Ok(Ok(entries)) => entries,
                _ => Vec::new(),
            };
        let mut current_bytes: u64 = run_dirs
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.allocated_bytes))
            .saturating_add(
                desktop_pg_dirs
                    .iter()
                    .fold(0u64, |acc, e| acc.saturating_add(e.allocated_bytes)),
            );
        if current_bytes <= budget {
            return;
        }

        let mut evicted_any = false;
        let run_bytes_by_name: HashMap<String, (u64, bool)> = run_dirs
            .iter()
            .map(|e| (e.name.clone(), (e.allocated_bytes, e.active)))
            .collect();

        // Priority 1: Legacy `runs/<id>/macos/` subdirectories (oldest first).
        run_dirs.sort_by_key(|e| e.modified);
        for entry in &run_dirs {
            if current_bytes <= budget || ctx.is_cancelled() {
                break;
            }
            if entry.active || !entry.has_legacy_macos_dir {
                continue;
            }
            let st_rm = Arc::clone(&storage);
            let name = entry.name.clone();
            if let Ok(Ok(freed)) =
                tokio::task::spawn_blocking(move || st_rm.remove_legacy_macos_dir(&name)).await
                && freed > 0
            {
                current_bytes = current_bytes.saturating_sub(freed);
                evicted_any = true;
                tracing::info!(
                    run = %entry.name,
                    freed_bytes = freed,
                    "budget cap: evicted legacy macOS guest disk"
                );
            }
        }

        // Priority 2: Idle `mac-sandbox` per-run staging dirs (oldest first).
        if current_bytes > budget && !ctx.is_cancelled() {
            let st_sb = Arc::clone(&storage);
            if let Ok(Ok(mut sb_dirs)) =
                tokio::task::spawn_blocking(move || st_sb.list_mac_sandbox_run_dirs()).await
            {
                sb_dirs.sort_by_key(|e| e.modified);
                for entry in sb_dirs {
                    if current_bytes <= budget || ctx.is_cancelled() {
                        break;
                    }
                    if entry.active {
                        continue;
                    }
                    let st_rm = Arc::clone(&storage);
                    let name = entry.name.clone();
                    if let Ok(Ok(freed)) =
                        tokio::task::spawn_blocking(move || st_rm.remove_mac_sandbox_run_dir(&name))
                            .await
                        && freed > 0
                    {
                        current_bytes = current_bytes.saturating_sub(freed);
                        evicted_any = true;
                        tracing::info!(
                            dir = %entry.name,
                            freed_bytes = freed,
                            "budget cap: evicted idle mac-sandbox staging dir"
                        );
                    }
                }
            }
        }

        // Priority 3: Idle ephemeral `desktop-playgrounds/` overlays (oldest first).
        if current_bytes > budget && !ctx.is_cancelled() {
            desktop_pg_dirs.sort_by_key(|e| e.modified);
            for entry in desktop_pg_dirs {
                if current_bytes <= budget || ctx.is_cancelled() {
                    break;
                }
                if entry.active {
                    continue;
                }
                let st_rm = Arc::clone(&storage);
                let name = entry.name.clone();
                if let Ok(Ok(freed)) =
                    tokio::task::spawn_blocking(move || st_rm.remove_desktop_playground_dir(&name))
                        .await
                    && freed > 0
                {
                    current_bytes = current_bytes.saturating_sub(freed);
                    evicted_any = true;
                    tracing::info!(
                        dir = %entry.name,
                        freed_bytes = freed,
                        "budget cap: evicted idle desktop playground overlay"
                    );
                }
            }
        }

        // Priority 4 & 5: Oldest idle chat workspaces, then oldest failed/cancelled workspaces.
        if current_bytes > budget && !ctx.is_cancelled() {
            let skip = self
                .other_backend
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let on_disk: Vec<Uuid> = run_dirs
                .iter()
                .filter(|e| !e.active)
                .filter_map(|e| Uuid::parse_str(&e.name).ok())
                .collect();
            if let Ok(candidates) =
                qr::list_budget_evictable_runs(&self.pool, &skip, &on_disk).await
            {
                for cand in candidates {
                    if current_bytes <= budget || ctx.is_cancelled() {
                        break;
                    }
                    let key = cand.id.to_string();
                    let Some(&(est_bytes, active)) = run_bytes_by_name.get(&key) else {
                        continue;
                    };
                    if active {
                        continue;
                    }
                    if matches!(cand.purpose.as_str(), "chat" | "space_coordinator")
                        && cand.state == "waiting"
                        && let Err(err) = self.expire_idle_chat(cand.id, cand.workspace_id).await
                    {
                        tracing::warn!(run = %cand.id, %err, "budget cap: expire idle chat");
                        continue;
                    }
                    self.cleanup_with_policy(ctx, cand.id, false).await;
                    // Confirm removal actually occurred before crediting freed bytes.
                    if !matches!(
                        self.backend.has_workspace(&ctx.cancel, &key).await,
                        Ok(true)
                    ) {
                        current_bytes = current_bytes.saturating_sub(est_bytes);
                        evicted_any = true;
                        tracing::info!(
                            run = %cand.id,
                            purpose = %cand.purpose,
                            state = %cand.state,
                            freed_bytes = est_bytes,
                            "budget cap: evicted idle run workspace"
                        );
                    }
                }
            }
        }

        if evicted_any {
            self.heartbeat(ctx).await;
        }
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

    /// Reaps orphaned blobs in `lfs-staging` belonging to declined, failed,
    /// pushed, or expired (>7d) push requests.
    pub async fn sweep_stale_lfs_staging(&self, _ctx: &Ctx) {
        let Some(blobs) = &self.blobs else {
            return;
        };
        let rows = match crate::store::code_review::stale_lfs_staged_push_requests(&self.pool, 50)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "sweep stale lfs staging");
                return;
            }
        };
        for (req_id, raw_objs) in rows {
            let staged = vesper_core::lfs::parse_staged_lfs_objects(&raw_objs);
            for obj in &staged {
                if let Err(err) = blobs
                    .delete(
                        vesper_core::config::BLOB_LFS_STAGING_BUCKET,
                        &obj.blob_key,
                    )
                    .await
                {
                    tracing::warn!(
                        push_request = %req_id,
                        blob_key = %obj.blob_key,
                        %err,
                        "delete stale lfs-staging blob"
                    );
                }
            }
            if let Err(err) =
                crate::store::code_review::clear_push_request_lfs_objects(&self.pool, req_id).await
            {
                tracing::warn!(push_request = %req_id, %err, "clear push_requests.lfs_objects");
            }
        }
    }
}

#[cfg(test)]
#[path = "runner_sweep_tests.rs"]
mod tests;
