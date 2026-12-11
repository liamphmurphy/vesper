//! Port of `server/internal/wiki/folder_sync.go`: live two-way
//! synchronization between local Markdown folders (Obsidian vaults, git
//! `docs/` trees) and Knowledge subtrees.
//!
//! Go confines file access with `os.Root`. Rust's standard library has no
//! equivalent, so every path is validated component by component and each
//! component is checked with `symlink_metadata`, refusing symbolic links
//! (the same policy the Go code enforces on top of `os.Root`).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{
    KnowledgeFolderSync, KnowledgeFolderSyncConflict, KnowledgeFolderSyncFile,
};

use super::notes::Save;
use super::queries::db;
use super::service::Service;
use super::vault::{export_notes, go_path_ext, split_frontmatter};
use super::vault_plan::{go_clean, go_path_dir};
use crate::artifacts::{MAX_MARKDOWN_BYTES, Properties, decode_properties, reserved_property};

pub const SYNC_DIRECTION_BIDIRECTIONAL: &str = "bidirectional";
pub const SYNC_DIRECTION_PULL_ONLY: &str = "pull_only";
pub const SYNC_DIRECTION_PUSH_ONLY: &str = "push_only";

pub const CONFLICT_POLICY_KEEP_BOTH: &str = "keep_both";
pub const CONFLICT_POLICY_LOCAL_WINS: &str = "local_wins";
pub const CONFLICT_POLICY_VESPER_WINS: &str = "vesper_wins";

const FOLDER_SYNC_MAX_FILES: usize = 2000;
const FOLDER_SYNC_POLL: Duration = Duration::from_secs(15);

const SYNC_COLS: &str = "id, workspace_id, user_id, local_path, knowledge_prefix, direction, conflict_policy, enabled, files_synced, last_synced_at, last_error, created_at, updated_at";
const CONFLICT_COLS: &str = "id, sync_id, workspace_id, user_id, rel_path, conflict_path, page_id, disk_hash, vesper_hash, status, created_at, resolved_at";
const FILE_COLS: &str =
    "sync_id, rel_path, page_id, last_disk_hash, last_vesper_hash, last_disk_mtime, last_synced_at";

/// The API representation of one mounted local folder sync binding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderSyncView {
    pub id: Uuid,
    pub local_path: String,
    pub knowledge_prefix: String,
    pub direction: String,
    pub conflict_policy: String,
    pub enabled: bool,
    pub files_synced: i64,
    pub open_conflicts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One unresolved or resolved file conflict in the sync queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderSyncConflictView {
    pub id: Uuid,
    pub sync_id: Uuid,
    pub rel_path: String,
    pub conflict_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_id: Option<Uuid>,
    pub disk_hash: String,
    pub vesper_hash: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Binds a local directory to a Knowledge subtree.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderSyncCreateInput {
    pub local_path: String,
    pub knowledge_prefix: String,
    pub direction: String,
    pub conflict_policy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Modifies an existing folder sync binding.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderSyncUpdateInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// Summarizes what a single sync pass transferred.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FolderSyncReport {
    pub sync_id: Uuid,
    pub pulled: i64,
    pub pushed: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub deleted: i64,
    pub conflicts: i64,
    pub unchanged: i64,
    pub skipped: i64,
    pub total: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Manages live two-way synchronization between local Markdown folders and
/// Knowledge subtrees.
pub struct FolderSyncService {
    pub wiki: Service,
    in_flight: StdMutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
}

impl FolderSyncService {
    pub fn new(wiki: Service) -> Self {
        Self {
            wiki,
            in_flight: StdMutex::new(HashMap::new()),
        }
    }

    fn pool(&self) -> &PgPool {
        &self.wiki.pool
    }

    async fn lock_sync(&self, id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let m = {
            let mut g = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            g.entry(id).or_default().clone()
        };
        m.lock_owned().await
    }

    /// Periodically synchronizes all enabled folder bindings in the
    /// background. Instant updates also arrive via the `sync` endpoint
    /// (driven by the macOS app's FSEvents watcher or manual "Sync now").
    pub async fn run_loop(&self, cancel: CancellationToken) {
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
        let mut ticker = tokio::time::interval(FOLDER_SYNC_POLL);
        loop {
            if let Err(e) = self.sync_all_enabled(&cancel).await
                && !cancel.is_cancelled()
            {
                tracing::debug!(err = %e, "folder sync pass error");
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = ticker.tick() => {}
            }
        }
    }

    /// Runs one sync pass across every enabled binding.
    pub async fn sync_all_enabled(&self, cancel: &CancellationToken) -> Result<(), AppError> {
        let rows = sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "SELECT {SYNC_COLS} FROM knowledge_folder_syncs
WHERE enabled = true
ORDER BY coalesce(last_synced_at, '1970-01-01'::timestamptz) ASC, created_at ASC"
        )))
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let mut errs: Vec<String> = Vec::new();
        for b in rows {
            if cancel.is_cancelled() {
                return Err(AppError::internal(std::io::Error::other("cancelled")));
            }
            if let Err(e) = self.sync_binding(&b).await {
                errs.push(e.to_string());
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(AppError::internal(std::io::Error::other(errs.join("\n"))))
        }
    }

    async fn count_open(&self, id: Uuid) -> i64 {
        sqlx::query_scalar::<_, i32>(
            "SELECT count(*)::int FROM knowledge_folder_sync_conflicts WHERE sync_id = $1 AND status = 'open'",
        )
        .bind(id)
        .fetch_one(self.pool())
        .await
        .map_or(0, i64::from)
    }

    async fn get_sync(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<KnowledgeFolderSync, AppError> {
        sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "SELECT {SYNC_COLS} FROM knowledge_folder_syncs WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(self.pool())
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)
    }

    /// Lists a user's folder sync bindings with open conflict counts.
    pub async fn list_syncs(&self, ws: Uuid, user: Uuid) -> Result<Vec<FolderSyncView>, AppError> {
        let rows = sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "SELECT {SYNC_COLS} FROM knowledge_folder_syncs
WHERE workspace_id = $1 AND user_id = $2
ORDER BY created_at DESC, id DESC"
        )))
        .bind(ws)
        .bind(user)
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let n = self.count_open(r.id).await;
            out.push(to_folder_sync_view(&r, n));
        }
        Ok(out)
    }

    /// Validates a local directory and creates a live two-way sync binding.
    pub async fn create_sync(
        &self,
        ws: Uuid,
        user: Uuid,
        input: FolderSyncCreateInput,
    ) -> Result<FolderSyncView, AppError> {
        let local = clean_local_sync_dir(&input.local_path)?;
        let prefix = clean_knowledge_prefix(&input.knowledge_prefix);
        let dir = validate_sync_direction(&input.direction)?;
        let policy = validate_conflict_policy(&input.conflict_policy)?;
        let enabled = input.enabled.unwrap_or(true);
        let row = sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO knowledge_folder_syncs (
  workspace_id, user_id, local_path, knowledge_prefix, direction, conflict_policy, enabled
) VALUES ($1, $2, $3, $4, $5, $6, $7)
RETURNING {SYNC_COLS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(&local)
        .bind(&prefix)
        .bind(&dir)
        .bind(&policy)
        .bind(enabled)
        .fetch_one(self.pool())
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|d| d.is_unique_violation())
            {
                AppError::conflict("this local folder is already synced")
            } else {
                db(e)
            }
        })?;
        Ok(to_folder_sync_view(&row, 0))
    }

    /// Updates prefix, direction, conflict policy, or enabled state.
    pub async fn update_sync(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: FolderSyncUpdateInput,
    ) -> Result<FolderSyncView, AppError> {
        let cur = self.get_sync(ws, user, id).await?;
        let prefix = match &input.knowledge_prefix {
            Some(p) => clean_knowledge_prefix(p),
            None => cur.knowledge_prefix.clone(),
        };
        let dir = match &input.direction {
            Some(d) => validate_sync_direction(d)?,
            None => cur.direction.clone(),
        };
        let policy = match &input.conflict_policy {
            Some(p) => validate_conflict_policy(p)?,
            None => cur.conflict_policy.clone(),
        };
        let enabled = input.enabled.unwrap_or(cur.enabled);
        let row = sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "UPDATE knowledge_folder_syncs
SET knowledge_prefix = $4,
    direction = $5,
    conflict_policy = $6,
    enabled = $7,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING {SYNC_COLS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .bind(&prefix)
        .bind(&dir)
        .bind(&policy)
        .bind(enabled)
        .fetch_one(self.pool())
        .await
        .map_err(db)?;
        let n = self.count_open(row.id).await;
        Ok(to_folder_sync_view(&row, n))
    }

    /// Unlinks a local folder without deleting local files or Knowledge pages.
    pub async fn delete_sync(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let n = sqlx::query(
            "DELETE FROM knowledge_folder_syncs WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(self.pool())
        .await
        .map_err(db)?
        .rows_affected();
        if n == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Runs an immediate sync pass for one binding owned by `user`.
    pub async fn sync_now(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<(FolderSyncView, FolderSyncReport), AppError> {
        let b = self.get_sync(ws, user, id).await?;
        self.sync_binding(&b).await
    }

    /// Lists open or historical conflicts for one sync binding.
    pub async fn list_conflicts(
        &self,
        ws: Uuid,
        user: Uuid,
        sync_id: Uuid,
        status: &str,
    ) -> Result<Vec<FolderSyncConflictView>, AppError> {
        self.get_sync(ws, user, sync_id).await?;
        let rows = sqlx::query_as::<_, KnowledgeFolderSyncConflict>(sqlx::AssertSqlSafe(format!(
            "SELECT {CONFLICT_COLS} FROM knowledge_folder_sync_conflicts
WHERE sync_id = $1
  AND workspace_id = $2
  AND user_id = $3
  AND ($4::text = '' OR status = $4)
ORDER BY created_at DESC, id DESC
LIMIT 200"
        )))
        .bind(sync_id)
        .bind(ws)
        .bind(user)
        .bind(status.trim())
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        Ok(rows.iter().map(to_conflict_view).collect())
    }

    async fn upsert_file(
        &self,
        sync_id: Uuid,
        rel: &str,
        page_id: Option<Uuid>,
        disk_hash: &str,
        vesper_hash: &str,
        mtime: Option<DateTime<Utc>>,
    ) -> Result<KnowledgeFolderSyncFile, AppError> {
        sqlx::query_as::<_, KnowledgeFolderSyncFile>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO knowledge_folder_sync_files (
  sync_id, rel_path, page_id, last_disk_hash, last_vesper_hash, last_disk_mtime, last_synced_at
) VALUES ($1, $2, $3, $4, $5, $6, now())
ON CONFLICT (sync_id, rel_path) DO UPDATE SET
  page_id = EXCLUDED.page_id,
  last_disk_hash = EXCLUDED.last_disk_hash,
  last_vesper_hash = EXCLUDED.last_vesper_hash,
  last_disk_mtime = EXCLUDED.last_disk_mtime,
  last_synced_at = now()
RETURNING {FILE_COLS}"
        )))
        .bind(sync_id)
        .bind(rel)
        .bind(page_id)
        .bind(disk_hash)
        .bind(vesper_hash)
        .bind(mtime)
        .fetch_one(self.pool())
        .await
        .map_err(db)
    }

    async fn delete_file(&self, sync_id: Uuid, rel: &str) -> Result<(), AppError> {
        sqlx::query("DELETE FROM knowledge_folder_sync_files WHERE sync_id = $1 AND rel_path = $2")
            .bind(sync_id)
            .bind(rel)
            .execute(self.pool())
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Records a watermark, adding to the report on failure.
    #[allow(clippy::too_many_arguments)]
    async fn watermark(
        &self,
        report: &mut FolderSyncReport,
        sync_id: Uuid,
        rel: &str,
        page_id: Option<Uuid>,
        disk_hash: &str,
        vesper_hash: &str,
        mtime: Option<DateTime<Utc>>,
    ) {
        if let Err(e) = self
            .upsert_file(sync_id, rel, page_id, disk_hash, vesper_hash, mtime)
            .await
        {
            report.errors.push(format!("watermark {rel}: {e}"));
        }
    }

    /// Resolves an open conflict by keeping local disk contents, keeping
    /// Vesper's page contents, or dismissing the conflict marker.
    pub async fn resolve_conflict(
        &self,
        ws: Uuid,
        user: Uuid,
        conflict_id: Uuid,
        resolution: &str,
    ) -> Result<FolderSyncConflictView, AppError> {
        let c = sqlx::query_as::<_, KnowledgeFolderSyncConflict>(sqlx::AssertSqlSafe(format!(
            "SELECT {CONFLICT_COLS} FROM knowledge_folder_sync_conflicts WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(conflict_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(self.pool())
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        if c.status != "open" {
            return Err(AppError::conflict(format!(
                "this conflict is already {}",
                c.status
            )));
        }
        let b = self.get_sync(ws, user, c.sync_id).await?;
        let _guard = self.lock_sync(b.id).await;
        let page_path = rel_path_to_knowledge_path(&b.knowledge_prefix, &c.rel_path);
        let open_root = || -> Result<PathBuf, AppError> {
            let real = clean_local_sync_dir(&b.local_path)?;
            let root = PathBuf::from(real);
            fs::read_dir(&root).map_err(|e| {
                AppError::invalid("resolution", format!("couldn't open local folder: {e}"))
            })?;
            Ok(root)
        };
        let next = match resolution.trim() {
            "use_local" => {
                let root = open_root()?;
                let (raw, mtime) = read_regular_file_in_root(
                    &root,
                    &c.rel_path,
                    MAX_MARKDOWN_BYTES,
                )
                .map_err(|e| {
                    AppError::invalid("resolution", format!("couldn't read local file: {e}"))
                })?;
                let (page_id, hash) = self
                    .import_disk_markdown(
                        b.workspace_id,
                        b.user_id,
                        &page_path,
                        &String::from_utf8_lossy(&raw),
                    )
                    .await?;
                self.upsert_file(
                    b.id,
                    &c.rel_path,
                    Some(page_id),
                    &hash_bytes(&raw),
                    &hash,
                    Some(mtime),
                )
                .await?;
                "resolved_local"
            }
            "use_vesper" => {
                let root = open_root()?;
                let (note, body, props) = pageview_note(self, &b, &page_path).await?;
                let rendered = render_note_for_disk(&note.1, &body, &props);
                write_file_atomic_in_root(&root, &c.rel_path, rendered.as_bytes()).map_err(
                    |e| AppError::invalid("resolution", format!("couldn't write local file: {e}")),
                )?;
                let mtime = file_mtime(&root.join(&c.rel_path));
                let h = hash_string(&rendered);
                self.upsert_file(b.id, &c.rel_path, Some(note.0), &h, &h, mtime)
                    .await?;
                "resolved_vesper"
            }
            "dismiss" => "dismissed",
            _ => {
                return Err(AppError::invalid(
                    "resolution",
                    "must be use_local, use_vesper, or dismiss",
                ));
            }
        };
        let resolved =
            sqlx::query_as::<_, KnowledgeFolderSyncConflict>(sqlx::AssertSqlSafe(format!(
                "UPDATE knowledge_folder_sync_conflicts
SET status = $4,
    resolved_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING {CONFLICT_COLS}"
            )))
            .bind(c.id)
            .bind(ws)
            .bind(user)
            .bind(next)
            .fetch_one(self.pool())
            .await
            .map_err(db)?;
        Ok(to_conflict_view(&resolved))
    }

    async fn record_status(
        &self,
        b: &KnowledgeFolderSync,
        files_synced: i32,
        last_error: &str,
    ) -> Result<KnowledgeFolderSync, AppError> {
        sqlx::query_as::<_, KnowledgeFolderSync>(sqlx::AssertSqlSafe(format!(
            "UPDATE knowledge_folder_syncs
SET files_synced = $2,
    last_synced_at = now(),
    last_error = $3,
    updated_at = now()
WHERE id = $1
RETURNING {SYNC_COLS}"
        )))
        .bind(b.id)
        .bind(files_synced)
        .bind(last_error)
        .fetch_one(self.pool())
        .await
        .map_err(db)
    }

    /// Records a failure on the binding and returns it as the pass's error.
    async fn fail(&self, b: &KnowledgeFolderSync, err: AppError) -> AppError {
        let _ = self
            .record_status(b, b.files_synced, &err.to_string())
            .await;
        err
    }

    async fn sync_binding(
        &self,
        b: &KnowledgeFolderSync,
    ) -> Result<(FolderSyncView, FolderSyncReport), AppError> {
        let _guard = self.lock_sync(b.id).await;
        let mut report = FolderSyncReport {
            sync_id: b.id,
            ..FolderSyncReport::default()
        };
        let real = match clean_local_sync_dir(&b.local_path) {
            Ok(p) => p,
            Err(e) => return Err(self.fail(b, e).await),
        };
        let root = PathBuf::from(real);
        if let Err(e) = fs::read_dir(&root) {
            return Err(self.fail(b, AppError::internal(e)).await);
        }

        // 1. Scan local Markdown files within the root, never following symlinks.
        struct DiskEntry {
            raw: Vec<u8>,
            hash: String,
            mtime: DateTime<Utc>,
        }
        let mut disk: BTreeMap<String, DiskEntry> = BTreeMap::new();
        let mut stack: Vec<String> = vec![String::new()];
        let mut visited: Vec<(String, String, fs::FileType)> = Vec::new();
        while let Some(dir) = stack.pop() {
            let dir_path = if dir.is_empty() {
                root.clone()
            } else {
                root.join(&dir)
            };
            let Ok(rd) = fs::read_dir(&dir_path) else {
                continue;
            };
            let mut entries: Vec<(String, fs::FileType)> = rd
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let ft = e.file_type().ok()?;
                    Some((e.file_name().to_string_lossy().into_owned(), ft))
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut subdirs = Vec::new();
            for (name, ft) in entries {
                let rel = if dir.is_empty() {
                    name.clone()
                } else {
                    format!("{dir}/{name}")
                };
                // Never follow file or directory symlinks.
                if ft.is_symlink() {
                    report.skipped += 1;
                    continue;
                }
                if name.starts_with('.') || name == "node_modules" || name == "__MACOSX" {
                    continue;
                }
                if ft.is_dir() {
                    subdirs.push(rel);
                    continue;
                }
                if !ft.is_file() {
                    report.skipped += 1;
                    continue;
                }
                visited.push((rel, name, ft));
            }
            // Depth-first in lexical order, like fs.WalkDir.
            for d in subdirs.into_iter().rev() {
                stack.push(d);
            }
            // Files of this directory are handled before descending, which
            // keeps the per-directory ordering stable.
            for (rel, name, _) in visited.drain(..) {
                // Skip conflict artifacts generated by Vesper itself.
                if name.contains(".vesper-conflict-")
                    || !go_path_ext(&name).eq_ignore_ascii_case(".md")
                {
                    continue;
                }
                if disk.len() >= FOLDER_SYNC_MAX_FILES {
                    report.skipped += 1;
                    continue;
                }
                match read_regular_file_in_root(&root, &rel, MAX_MARKDOWN_BYTES) {
                    Ok((raw, mtime)) => {
                        let hash = hash_bytes(&raw);
                        disk.insert(rel, DiskEntry { raw, hash, mtime });
                    }
                    Err(SyncFsError::TooLarge | SyncFsError::Symlink(_)) => report.skipped += 1,
                    Err(e) => report.errors.push(format!("{name}: {e}")),
                }
            }
        }

        // 2. Load current Vesper pages under knowledge_prefix.
        struct VesperEntry {
            page_id: Uuid,
            rendered: String,
            hash: String,
        }
        let mut vesper: BTreeMap<String, VesperEntry> = BTreeMap::new();
        let notes = {
            let mut conn = self.pool().acquire().await.map_err(db)?;
            export_notes(&mut conn, b.workspace_id, Some(b.user_id)).await?
        };
        for n in notes {
            let (Some(path), Some(body)) = (n.path.as_deref(), n.body_md.as_deref()) else {
                continue;
            };
            let Some(rel) = knowledge_path_to_rel_path(&b.knowledge_prefix, path) else {
                continue;
            };
            let rendered = render_note_for_disk(&n.title, body, &n.properties);
            vesper.insert(
                rel,
                VesperEntry {
                    page_id: n.id,
                    hash: hash_string(&rendered),
                    rendered,
                },
            );
        }

        // 3. Load watermarks.
        let wm_rows = sqlx::query_as::<_, KnowledgeFolderSyncFile>(sqlx::AssertSqlSafe(format!(
            "SELECT {FILE_COLS} FROM knowledge_folder_sync_files WHERE sync_id = $1 ORDER BY rel_path ASC"
        )))
        .bind(b.id)
        .fetch_all(self.pool())
        .await
        .map_err(db)?;
        let wm_by_rel: HashMap<String, KnowledgeFolderSyncFile> = wm_rows
            .into_iter()
            .map(|w| (w.rel_path.clone(), w))
            .collect();

        let mut all_rels: Vec<String> = disk.keys().chain(vesper.keys()).cloned().collect();
        all_rels.sort();
        all_rels.dedup();

        let can_pull =
            b.direction == SYNC_DIRECTION_BIDIRECTIONAL || b.direction == SYNC_DIRECTION_PULL_ONLY;
        let can_push =
            b.direction == SYNC_DIRECTION_BIDIRECTIONAL || b.direction == SYNC_DIRECTION_PUSH_ONLY;

        for rel in &all_rels {
            let d = disk.get(rel);
            let v = vesper.get(rel);
            let wm = wm_by_rel.get(rel);
            let page_path = rel_path_to_knowledge_path(&b.knowledge_prefix, rel);
            match (d, v) {
                (Some(d), None) => {
                    if wm.is_some_and(|w| d.hash == w.last_disk_hash) {
                        // Page was deleted or moved in Vesper while the disk file remained unchanged.
                        if !can_push {
                            report.unchanged += 1;
                            continue;
                        }
                        if let Err(e) = remove_regular_file_in_root(&root, rel) {
                            report.errors.push(format!("delete disk {rel}: {e}"));
                            continue;
                        }
                        if let Err(e) = self.delete_file(b.id, rel).await {
                            report.errors.push(format!("watermark delete {rel}: {e}"));
                        }
                        report.deleted += 1;
                        continue;
                    }
                    if !can_pull {
                        report.unchanged += 1;
                        continue;
                    }
                    let text = String::from_utf8_lossy(&d.raw).into_owned();
                    if text.trim().is_empty() {
                        report.skipped += 1;
                        continue;
                    }
                    match self
                        .import_disk_markdown(b.workspace_id, b.user_id, &page_path, &text)
                        .await
                    {
                        Err(e) => {
                            report.errors.push(format!("pull {rel}: {e}"));
                            continue;
                        }
                        Ok((page_id, vhash)) => {
                            self.watermark(
                                &mut report,
                                b.id,
                                rel,
                                Some(page_id),
                                &d.hash,
                                &vhash,
                                Some(d.mtime),
                            )
                            .await;
                            report.pulled += 1;
                        }
                    }
                }
                (None, Some(v)) => {
                    if wm.is_some_and(|w| v.hash == w.last_vesper_hash) {
                        // File was deleted or renamed on disk while the Vesper page remained unchanged.
                        if !can_pull {
                            report.unchanged += 1;
                            continue;
                        }
                        match self
                            .wiki
                            .delete_page_as_user(b.workspace_id, b.user_id, v.page_id)
                            .await
                        {
                            Err(AppError::NotFound) | Ok(()) => {}
                            Err(e) => {
                                report.errors.push(format!("delete vesper {rel}: {e}"));
                                continue;
                            }
                        }
                        if let Err(e) = self.delete_file(b.id, rel).await {
                            report.errors.push(format!("watermark delete {rel}: {e}"));
                        }
                        report.deleted += 1;
                        continue;
                    }
                    if !can_push {
                        report.unchanged += 1;
                        continue;
                    }
                    if let Err(e) = write_file_atomic_in_root(&root, rel, v.rendered.as_bytes()) {
                        report.errors.push(format!("push {rel}: {e}"));
                        continue;
                    }
                    self.watermark(
                        &mut report,
                        b.id,
                        rel,
                        Some(v.page_id),
                        &v.hash,
                        &v.hash,
                        Some(Utc::now()),
                    )
                    .await;
                    report.pushed += 1;
                }
                (Some(d), Some(v)) => {
                    let disk_changed = wm.is_none_or(|w| d.hash != w.last_disk_hash);
                    let vesper_changed = wm.is_none_or(|w| v.hash != w.last_vesper_hash);
                    let text = String::from_utf8_lossy(&d.raw).into_owned();
                    // Identical rendered content (even without watermark) => converge cleanly.
                    if d.hash == v.hash || normalize_body_equal(&text, &v.rendered) {
                        if wm.is_none_or(|w| {
                            w.last_disk_hash != d.hash || w.last_vesper_hash != v.hash
                        }) {
                            self.watermark(
                                &mut report,
                                b.id,
                                rel,
                                Some(v.page_id),
                                &d.hash,
                                &v.hash,
                                Some(d.mtime),
                            )
                            .await;
                        }
                        report.unchanged += 1;
                        continue;
                    }
                    if disk_changed && !vesper_changed {
                        if !can_pull {
                            report.unchanged += 1;
                            continue;
                        }
                        match self
                            .import_disk_markdown(b.workspace_id, b.user_id, &page_path, &text)
                            .await
                        {
                            Err(e) => {
                                report.errors.push(format!("pull {rel}: {e}"));
                                continue;
                            }
                            Ok((page_id, vhash)) => {
                                self.watermark(
                                    &mut report,
                                    b.id,
                                    rel,
                                    Some(page_id),
                                    &d.hash,
                                    &vhash,
                                    Some(d.mtime),
                                )
                                .await;
                                report.pulled += 1;
                            }
                        }
                    } else if !disk_changed && vesper_changed {
                        if !can_push {
                            report.unchanged += 1;
                            continue;
                        }
                        if let Err(e) = write_file_atomic_in_root(&root, rel, v.rendered.as_bytes())
                        {
                            report.errors.push(format!("push {rel}: {e}"));
                            continue;
                        }
                        self.watermark(
                            &mut report,
                            b.id,
                            rel,
                            Some(v.page_id),
                            &v.hash,
                            &v.hash,
                            Some(Utc::now()),
                        )
                        .await;
                        report.pushed += 1;
                    } else {
                        // Both disk and Vesper changed independently since the last watermark.
                        match b.conflict_policy.as_str() {
                            CONFLICT_POLICY_LOCAL_WINS => {
                                if can_pull {
                                    match self
                                        .import_disk_markdown(
                                            b.workspace_id,
                                            b.user_id,
                                            &page_path,
                                            &text,
                                        )
                                        .await
                                    {
                                        Err(e) => {
                                            report
                                                .errors
                                                .push(format!("conflict local_wins {rel}: {e}"));
                                            continue;
                                        }
                                        Ok((page_id, vhash)) => {
                                            self.watermark(
                                                &mut report,
                                                b.id,
                                                rel,
                                                Some(page_id),
                                                &d.hash,
                                                &vhash,
                                                Some(d.mtime),
                                            )
                                            .await;
                                            report.pulled += 1;
                                        }
                                    }
                                }
                            }
                            CONFLICT_POLICY_VESPER_WINS => {
                                if can_push {
                                    if let Err(e) =
                                        write_file_atomic_in_root(&root, rel, v.rendered.as_bytes())
                                    {
                                        report
                                            .errors
                                            .push(format!("conflict vesper_wins {rel}: {e}"));
                                        continue;
                                    }
                                    self.watermark(
                                        &mut report,
                                        b.id,
                                        rel,
                                        Some(v.page_id),
                                        &v.hash,
                                        &v.hash,
                                        Some(Utc::now()),
                                    )
                                    .await;
                                    report.pushed += 1;
                                }
                            }
                            _ => {
                                // keep_both: preserve Vesper's version alongside the local file and enqueue a conflict.
                                let conflict_rel = make_conflict_rel_path(rel, Utc::now());
                                if let Err(e) = write_file_atomic_in_root(
                                    &root,
                                    &conflict_rel,
                                    v.rendered.as_bytes(),
                                ) {
                                    report.errors.push(format!("conflict backup {rel}: {e}"));
                                }
                                let created = sqlx::query(
                                    "INSERT INTO knowledge_folder_sync_conflicts (
  sync_id, workspace_id, user_id, rel_path, conflict_path, page_id, disk_hash, vesper_hash, status
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'open')",
                                )
                                .bind(b.id)
                                .bind(b.workspace_id)
                                .bind(b.user_id)
                                .bind(rel)
                                .bind(&conflict_rel)
                                .bind(v.page_id)
                                .bind(&d.hash)
                                .bind(&v.hash)
                                .execute(self.pool())
                                .await;
                                if let Err(e) = created {
                                    report.errors.push(format!("conflict record {rel}: {e}"));
                                }
                                // Advance watermarks so the same conflict isn't re-created every poll while open.
                                self.watermark(
                                    &mut report,
                                    b.id,
                                    rel,
                                    Some(v.page_id),
                                    &d.hash,
                                    &v.hash,
                                    Some(d.mtime),
                                )
                                .await;
                                report.conflicts += 1;
                            }
                        }
                    }
                }
                (None, None) => {}
            }
        }

        // Clean up stale watermarks whose file is now absent from both disk and Vesper.
        for rel in wm_by_rel.keys() {
            if !disk.contains_key(rel)
                && !vesper.contains_key(rel)
                && let Err(e) = self.delete_file(b.id, rel).await
            {
                report.errors.push(format!("watermark cleanup {rel}: {e}"));
            }
        }

        report.total = i64::try_from(all_rels.len()).unwrap_or(i64::MAX);
        let last_err = report
            .errors
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        let files_synced = (report.total - report.deleted).max(0);
        let updated = self
            .record_status(
                b,
                i32::try_from(files_synced).unwrap_or(i32::MAX),
                &last_err,
            )
            .await?;
        let open = self.count_open(b.id).await;
        Ok((to_folder_sync_view(&updated, open), report))
    }

    async fn import_disk_markdown(
        &self,
        ws: Uuid,
        user: Uuid,
        page_path: &str,
        raw: &str,
    ) -> Result<(Uuid, String), AppError> {
        let (body, mut props) = match split_frontmatter(raw) {
            Ok(v) => v,
            // Treat malformed frontmatter as literal markdown so edits are never dropped.
            Err(_) => (
                raw.replace("\r\n", "\n")
                    .trim_start_matches('\u{feff}')
                    .to_owned(),
                Properties::new(),
            ),
        };
        let title = props
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        props.retain(|k, _| !reserved_property(k));
        let body = if body.trim().is_empty() {
            "\n".to_owned()
        } else {
            body
        };
        let res = self
            .wiki
            .save_as_user(
                ws,
                user,
                Save {
                    path: page_path.to_owned(),
                    body: body.clone(),
                    title,
                    properties: Some(props),
                    note: "Synced from local folder".to_owned(),
                    ..Save::default()
                },
            )
            .await?;
        let version_props = res
            .version
            .as_ref()
            .map_or(Value::Null, |v| v.properties.clone());
        let rendered = render_note_for_disk(&res.note.title, &body, &version_props);
        Ok((res.note.id, hash_string(&rendered)))
    }
}

/// The note at `path` as the sync's user sees it: `(id, title)`, body, properties.
async fn pageview_note(
    s: &FolderSyncService,
    b: &KnowledgeFolderSync,
    path: &str,
) -> Result<((Uuid, String), String, Value), AppError> {
    let mut conn = s.pool().acquire().await.map_err(db)?;
    let note = crate::links::get_note_by_path(&mut conn, b.workspace_id, path, Some(b.user_id))
        .await?
        .filter(|n| n.current_version_id.is_some())
        .ok_or_else(|| {
            AppError::invalid("resolution", format!("Vesper page {path:?} wasn't found"))
        })?;
    let ver = super::queries::get_artifact_version(
        &mut conn,
        b.workspace_id,
        note.id,
        note.current_version_id.unwrap_or_default(),
        Some(b.user_id),
    )
    .await?
    .filter(|v| v.body_md.is_some())
    .ok_or_else(|| AppError::invalid("resolution", "couldn't read Vesper page version"))?;
    Ok((
        (note.id, note.title.clone()),
        ver.body_md.unwrap_or_default(),
        ver.properties,
    ))
}

pub(crate) fn render_note_for_disk(title: &str, body: &str, raw_props: &Value) -> String {
    let props = decode_properties(raw_props);
    let mut cleaned: BTreeMap<String, Value> = props
        .into_iter()
        .filter(|(k, _)| !reserved_property(k) && k != "vesper_unindexed_aliases")
        .collect();
    let mut body = body.replace("\r\n", "\n");
    if cleaned.is_empty() {
        if !body.ends_with('\n') {
            body.push('\n');
        }
        return body;
    }
    let mut out = String::from("---\n");
    if !title.is_empty() {
        cleaned.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    let mut map = serde_yaml::Mapping::new();
    for (k, v) in &cleaned {
        if let Ok(y) = serde_yaml::to_value(v) {
            map.insert(serde_yaml::Value::String(k.clone()), y);
        }
    }
    if let Ok(y) = serde_yaml::to_string(&map) {
        out.push_str(&y);
    }
    out.push_str("---\n\n");
    out.push_str(body.trim_start_matches('\n'));
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn normalize_body_equal(disk_raw: &str, vesper_rendered: &str) -> bool {
    match (
        split_frontmatter(disk_raw),
        split_frontmatter(vesper_rendered),
    ) {
        (Ok((db, _)), Ok((vb, _))) => db.trim() == vb.trim(),
        _ => disk_raw.replace("\r\n", "\n").trim() == vesper_rendered.replace("\r\n", "\n").trim(),
    }
}

// ------------------------------------------------------------ file access

#[derive(Debug)]
pub(crate) enum SyncFsError {
    TooLarge,
    Symlink(String),
    Other(String),
}

impl std::fmt::Display for SyncFsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncFsError::TooLarge => f.write_str("file exceeds markdown size limit"),
            SyncFsError::Symlink(p) => {
                write!(f, "symbolic links are not allowed in synced folders: {p:?}")
            }
            SyncFsError::Other(s) => f.write_str(s),
        }
    }
}

impl From<std::io::Error> for SyncFsError {
    fn from(e: std::io::Error) -> Self {
        SyncFsError::Other(e.to_string())
    }
}

/// Go `fs.ValidPath` plus the extra rules of `cleanRelPathInRoot`.
fn clean_rel_path_in_root(rel: &str) -> Result<&str, SyncFsError> {
    let valid = !rel.is_empty()
        && rel != "."
        && !rel.contains('\\')
        && !rel.contains('\0')
        && !rel.starts_with('/')
        && !rel.ends_with('/')
        && rel
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..");
    if valid {
        Ok(rel)
    } else {
        Err(SyncFsError::Other(format!("invalid relative path {rel:?}")))
    }
}

/// Lstat of every prefix of `rel`; a symbolic link anywhere is refused.
fn reject_symlink_components(root: &Path, rel: &str) -> Result<(), SyncFsError> {
    let mut cur = root.to_path_buf();
    let mut seen = String::new();
    for part in rel.split('/') {
        cur.push(part);
        if !seen.is_empty() {
            seen.push('/');
        }
        seen.push_str(part);
        let md = fs::symlink_metadata(&cur)?;
        if md.file_type().is_symlink() {
            return Err(SyncFsError::Symlink(seen));
        }
    }
    Ok(())
}

fn modified(md: &fs::Metadata) -> DateTime<Utc> {
    md.modified()
        .map_or_else(|_| Utc::now(), DateTime::<Utc>::from)
}

fn file_mtime(p: &Path) -> Option<DateTime<Utc>> {
    fs::symlink_metadata(p).ok().map(|m| modified(&m))
}

/// The bytes and modification time of a regular file inside `root`.
pub(crate) fn read_regular_file_in_root(
    root: &Path,
    rel: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, DateTime<Utc>), SyncFsError> {
    let rel = clean_rel_path_in_root(rel)?;
    reject_symlink_components(root, rel)?;
    let f = fs::File::open(root.join(rel))?;
    let md = f.metadata()?;
    if !md.is_file() {
        return Err(SyncFsError::Other(format!("not a regular file: {rel:?}")));
    }
    if md.len() > max_bytes as u64 {
        return Err(SyncFsError::TooLarge);
    }
    let mut raw = Vec::new();
    f.take(max_bytes as u64 + 1).read_to_end(&mut raw)?;
    if raw.len() > max_bytes {
        return Err(SyncFsError::TooLarge);
    }
    Ok((raw, modified(&md)))
}

fn not_found(e: &SyncFsError, root: &Path, rel: &str) -> bool {
    matches!(e, SyncFsError::Other(_))
        && !root.join(rel).exists()
        && fs::symlink_metadata(root.join(rel)).is_err()
}

pub(crate) fn remove_regular_file_in_root(root: &Path, rel: &str) -> Result<(), SyncFsError> {
    let rel = clean_rel_path_in_root(rel)?;
    if let Err(e) = reject_symlink_components(root, rel) {
        if not_found(&e, root, rel) {
            return Ok(());
        }
        return Err(e);
    }
    let dst = root.join(rel);
    let md = match fs::symlink_metadata(&dst) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if md.file_type().is_symlink() {
        return Err(SyncFsError::Symlink(rel.to_owned()));
    }
    if !md.is_file() {
        return Err(SyncFsError::Other(format!(
            "target {rel:?} is not a regular file"
        )));
    }
    match fs::remove_file(&dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write_file_atomic_in_root(
    root: &Path,
    rel: &str,
    data: &[u8],
) -> Result<(), SyncFsError> {
    let rel = clean_rel_path_in_root(rel)?;
    let dir = go_path_dir(rel);
    if dir != "." {
        let mut cur = root.to_path_buf();
        let mut seen = String::new();
        for part in dir.split('/') {
            cur.push(part);
            if !seen.is_empty() {
                seen.push('/');
            }
            seen.push_str(part);
            match fs::symlink_metadata(&cur) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)?;
                }
                Err(e) => return Err(e.into()),
                Ok(md) => {
                    if md.file_type().is_symlink() {
                        return Err(SyncFsError::Symlink(format!("directory {seen}")));
                    }
                    if !md.is_dir() {
                        return Err(SyncFsError::Other(format!(
                            "parent path {seen:?} is not a directory"
                        )));
                    }
                }
            }
        }
    }
    let dst = root.join(rel);
    match fs::symlink_metadata(&dst) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                return Err(SyncFsError::Symlink(rel.to_owned()));
            }
            if !md.is_file() {
                return Err(SyncFsError::Other(format!(
                    "target {rel:?} is not a regular file"
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let tmp = root
        .join(&dir)
        .join(format!(".vesper-sync-{}", Uuid::new_v4()));
    let tmp = if dir == "." {
        root.join(format!(".vesper-sync-{}", Uuid::new_v4()))
    } else {
        tmp
    };
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    if let Err(e) = f.write_all(data).and_then(|()| f.flush()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    drop(f);
    if fs::symlink_metadata(&dst).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = fs::remove_file(&tmp);
        return Err(SyncFsError::Symlink(rel.to_owned()));
    }
    if let Err(e) = fs::rename(&tmp, &dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn check_forbidden_local_sync_dir(p: &str) -> Result<(), AppError> {
    const FORBIDDEN: &[&str] = &[
        "/",
        "/System",
        "/usr",
        "/etc",
        "/bin",
        "/sbin",
        "/Library",
        "/var",
        "/private",
        "/private/etc",
        "/private/var",
        "/proc",
        "/sys",
        "/dev",
        "/root",
        "/Users",
        "/home",
    ];
    if FORBIDDEN.contains(&p) {
        return Err(AppError::invalid(
            "local_path",
            "cannot sync a system root directory",
        ));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let clean_home = go_clean(&home.to_string_lossy());
        let msg = "cannot sync home directory directly; choose a subfolder";
        if p == clean_home {
            return Err(AppError::invalid("local_path", msg));
        }
        if let Ok(real) = fs::canonicalize(&clean_home)
            && p == go_clean(&real.to_string_lossy())
        {
            return Err(AppError::invalid("local_path", msg));
        }
    }
    Ok(())
}

pub(crate) fn clean_local_sync_dir(raw: &str) -> Result<String, AppError> {
    let mut p = raw.trim().to_owned();
    if p.is_empty() {
        return Err(AppError::invalid(
            "local_path",
            "choose a local folder path",
        ));
    }
    if (p == "~" || p.starts_with("~/"))
        && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
    {
        let home = home.to_string_lossy().into_owned();
        p = if p == "~" {
            home
        } else {
            go_clean(&format!("{home}/{}", &p[2..]))
        };
    }
    if !p.starts_with('/') {
        return Err(AppError::invalid(
            "local_path",
            "local folder path must be absolute",
        ));
    }
    let p = go_clean(&p);
    check_forbidden_local_sync_dir(&p)?;
    let linfo = fs::symlink_metadata(&p)
        .map_err(|e| AppError::invalid("local_path", format!("folder isn't accessible: {e}")))?;
    if linfo.file_type().is_symlink() {
        return Err(AppError::invalid(
            "local_path",
            "local folder path cannot be a symbolic link",
        ));
    }
    if !linfo.is_dir() {
        return Err(AppError::invalid("local_path", "path must be a directory"));
    }
    let real = fs::canonicalize(&p)
        .map_err(|e| AppError::invalid("local_path", format!("folder isn't accessible: {e}")))?;
    let real = go_clean(&real.to_string_lossy());
    check_forbidden_local_sync_dir(&real)?;
    Ok(real)
}

pub(crate) fn clean_knowledge_prefix(raw: &str) -> String {
    raw.replace('\\', "/").trim().trim_matches('/').to_owned()
}

pub(crate) fn rel_path_to_knowledge_path(prefix: &str, rel: &str) -> String {
    let base = &rel[..rel.len() - go_path_ext(rel).len()];
    if prefix.is_empty() {
        base.to_owned()
    } else {
        format!("{prefix}/{base}")
    }
}

pub(crate) fn knowledge_path_to_rel_path(prefix: &str, note_path: &str) -> Option<String> {
    let np = note_path.trim().trim_matches('/');
    if np.is_empty() {
        return None;
    }
    if prefix.is_empty() {
        return Some(format!("{np}.md"));
    }
    let want = format!("{}/", prefix.to_lowercase());
    if !np.to_lowercase().starts_with(&want) {
        return None;
    }
    let sub = np.get(prefix.len() + 1..)?;
    if sub.is_empty() {
        return None;
    }
    Some(format!("{sub}.md"))
}

pub(crate) fn make_conflict_rel_path(rel: &str, now: DateTime<Utc>) -> String {
    let ext = go_path_ext(rel);
    let base = &rel[..rel.len() - ext.len()];
    format!(
        "{base}.vesper-conflict-{}{ext}",
        now.format("%Y%m%d-%H%M%S")
    )
}

pub(crate) fn validate_sync_direction(raw: &str) -> Result<String, AppError> {
    let d = raw.trim();
    match d {
        "" => Ok(SYNC_DIRECTION_BIDIRECTIONAL.to_owned()),
        SYNC_DIRECTION_BIDIRECTIONAL | SYNC_DIRECTION_PULL_ONLY | SYNC_DIRECTION_PUSH_ONLY => {
            Ok(d.to_owned())
        }
        _ => Err(AppError::invalid(
            "direction",
            "must be bidirectional, pull_only, or push_only",
        )),
    }
}

pub(crate) fn validate_conflict_policy(raw: &str) -> Result<String, AppError> {
    let p = raw.trim();
    match p {
        "" => Ok(CONFLICT_POLICY_KEEP_BOTH.to_owned()),
        CONFLICT_POLICY_KEEP_BOTH | CONFLICT_POLICY_LOCAL_WINS | CONFLICT_POLICY_VESPER_WINS => {
            Ok(p.to_owned())
        }
        _ => Err(AppError::invalid(
            "conflict_policy",
            "must be keep_both, local_wins, or vesper_wins",
        )),
    }
}

fn hash_bytes(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn hash_string(s: &str) -> String {
    hash_bytes(s.as_bytes())
}

fn to_folder_sync_view(r: &KnowledgeFolderSync, open_conflicts: i64) -> FolderSyncView {
    FolderSyncView {
        id: r.id,
        local_path: r.local_path.clone(),
        knowledge_prefix: r.knowledge_prefix.clone(),
        direction: r.direction.clone(),
        conflict_policy: r.conflict_policy.clone(),
        enabled: r.enabled,
        files_synced: i64::from(r.files_synced),
        open_conflicts,
        last_synced_at: r.last_synced_at,
        last_error: r.last_error.clone(),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn to_conflict_view(r: &KnowledgeFolderSyncConflict) -> FolderSyncConflictView {
    FolderSyncConflictView {
        id: r.id,
        sync_id: r.sync_id,
        rel_path: r.rel_path.clone(),
        conflict_path: r.conflict_path.clone(),
        page_id: r.page_id,
        disk_hash: r.disk_hash.clone(),
        vesper_hash: r.vesper_hash.clone(),
        status: r.status.clone(),
        created_at: r.created_at,
        resolved_at: r.resolved_at,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::links::get_note_by_path;
    use crate::wiki::notes::{MODE_CREATE, MODE_REPLACE};
    use crate::wiki::queries::get_artifact_version;
    use crate::wiki::test_support::{Env, setup};

    fn svc(e: &Env) -> FolderSyncService {
        FolderSyncService::new(e.svc.clone())
    }

    async fn create_page(e: &Env, path: &str, body: &str) {
        e.svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    path: path.into(),
                    body: body.into(),
                    mode: MODE_CREATE.into(),
                    ..Save::default()
                },
            )
            .await
            .expect("create page");
    }

    async fn replace_page(e: &Env, path: &str, body: &str) {
        e.svc
            .save_as_user(
                e.ws,
                e.me,
                Save {
                    path: path.into(),
                    body: body.into(),
                    mode: MODE_REPLACE.into(),
                    ..Save::default()
                },
            )
            .await
            .expect("replace page");
    }

    async fn page(e: &Env, path: &str) -> Option<vesper_db::models::Artifact> {
        let mut c = e.pool().acquire().await.expect("conn");
        get_note_by_path(&mut c, e.ws, path, Some(e.me))
            .await
            .expect("query")
    }

    async fn page_body(e: &Env, path: &str) -> Option<String> {
        let note = page(e, path).await?;
        let mut c = e.pool().acquire().await.expect("conn");
        get_artifact_version(&mut c, e.ws, note.id, note.current_version_id?, Some(e.me))
            .await
            .expect("version")?
            .body_md
    }

    fn create_input(dir: &Path, prefix: &str) -> FolderSyncCreateInput {
        FolderSyncCreateInput {
            local_path: dir.to_string_lossy().into_owned(),
            knowledge_prefix: prefix.into(),
            direction: SYNC_DIRECTION_BIDIRECTIONAL.into(),
            conflict_policy: CONFLICT_POLICY_KEEP_BOTH.into(),
            enabled: None,
        }
    }

    #[test]
    fn path_helpers() {
        assert_eq!(rel_path_to_knowledge_path("Vault", "A/b.md"), "Vault/A/b");
        assert_eq!(rel_path_to_knowledge_path("", "A/b.md"), "A/b");
        assert_eq!(
            knowledge_path_to_rel_path("vault", "Vault/Ideas/Ship"),
            Some("Ideas/Ship.md".to_owned())
        );
        assert_eq!(knowledge_path_to_rel_path("Vault", "Other/x"), None);
        assert_eq!(knowledge_path_to_rel_path("Vault", "Vault"), None);
        assert!(validate_sync_direction("sideways").is_err());
        assert!(validate_conflict_policy("coin_flip").is_err());
        assert!(clean_rel_path_in_root("../x").is_err());
        assert!(clean_rel_path_in_root("a//b").is_err());
        assert!(clean_rel_path_in_root("a/b.md").is_ok());
        let now = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .expect("time")
            .with_timezone(&Utc);
        assert_eq!(
            make_conflict_rel_path("a/b.md", now),
            "a/b.vesper-conflict-20260102-030405.md"
        );
    }

    #[tokio::test]
    async fn bidirectional_and_conflict_resolution() {
        let Some(e) = setup().await else { return };
        Box::pin(async {
            let fs_svc = svc(&e);
            // Reject dangerous system root paths.
            let bad = fs_svc
                .create_sync(
                    e.ws,
                    e.me,
                    FolderSyncCreateInput {
                        local_path: "/etc".into(),
                        ..FolderSyncCreateInput::default()
                    },
                )
                .await;
            assert!(bad.is_err(), "expected /etc to be rejected");

            let tmp = tempfile::tempdir().expect("tempdir");
            let dir = tmp.path();
            fs::create_dir_all(dir.join("Projects")).expect("mkdir");
            fs::create_dir_all(dir.join(".obsidian")).expect("mkdir");
            fs::write(dir.join(".obsidian/config.md"), "ignored").expect("write");
            let disk_note = dir.join("Projects/Roadmap.md");
            fs::write(&disk_note, "# Roadmap\n\nInitial local plan.\n").expect("write");
            create_page(
                &e,
                "Vault/Ideas/Ship Fast",
                "Written inside Vesper Knowledge.\n",
            )
            .await;

            let binding = fs_svc
                .create_sync(e.ws, e.me, create_input(dir, "Vault"))
                .await
                .expect("create sync");

            // First sync: pull Projects/Roadmap.md and push Vault/Ideas/Ship Fast.
            let (view, rep) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("sync 1");
            assert!(
                rep.pulled == 1 && rep.pushed == 1 && rep.conflicts == 0,
                "unexpected sync #1 report: {rep:?}"
            );
            assert_eq!(view.files_synced, 2);
            let pushed = fs::read_to_string(dir.join("Ideas/Ship Fast.md")).expect("pushed file");
            assert!(
                pushed.contains("Written inside Vesper Knowledge."),
                "{pushed:?}"
            );

            // Second sync with no edits: unchanged.
            let (_, rep2) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("sync 2");
            assert!(
                rep2.pulled == 0 && rep2.pushed == 0 && rep2.conflicts == 0 && rep2.unchanged == 2,
                "expected unchanged sync #2, got {rep2:?}"
            );

            // Edit BOTH disk and Vesper on Roadmap to trigger a keep_both conflict.
            fs::write(&disk_note, "# Roadmap\n\nEdited in Neovim.\n").expect("write");
            replace_page(
                &e,
                "Vault/Projects/Roadmap",
                "# Roadmap\n\nEdited in Vesper UI.\n",
            )
            .await;
            let (view3, rep3) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("sync 3");
            assert!(
                rep3.conflicts == 1 && view3.open_conflicts == 1,
                "expected 1 open conflict, got rep={rep3:?} view={view3:?}"
            );
            let conflicts = fs_svc
                .list_conflicts(e.ws, e.me, binding.id, "open")
                .await
                .expect("conflicts");
            assert_eq!(conflicts.len(), 1);
            let backup = fs::read_to_string(dir.join(&conflicts[0].conflict_path)).expect("backup");
            assert!(backup.contains("Edited in Vesper UI."), "{backup:?}");

            // Resolve conflict choosing local disk version.
            let resolved = fs_svc
                .resolve_conflict(e.ws, e.me, conflicts[0].id, "use_local")
                .await
                .expect("resolve");
            assert_eq!(resolved.status, "resolved_local");
            let body = page_body(&e, "Vault/Projects/Roadmap")
                .await
                .unwrap_or_default();
            assert!(
                body.contains("Edited in Neovim."),
                "page not updated to local content: {body:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn rejects_symlinks_and_unsafe_roots() {
        let Some(e) = setup().await else { return };
        Box::pin(async {
            let fs_svc = svc(&e);
            // 1. Reject unsafe roots: system roots, $HOME, and symlinked root directories.
            if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
                let home = home.to_string_lossy().into_owned();
                for bad in ["~", "~/", "~/.", home.as_str()] {
                    let r = fs_svc
                        .create_sync(
                            e.ws,
                            e.me,
                            FolderSyncCreateInput {
                                local_path: bad.into(),
                                ..FolderSyncCreateInput::default()
                            },
                        )
                        .await;
                    assert!(r.is_err(), "expected create_sync({bad:?}) to be rejected");
                }
            }
            let outside = tempfile::tempdir().expect("outside");
            let link_parent = tempfile::tempdir().expect("link parent");
            let symlink_root = link_parent.path().join("vault-link");
            symlink(outside.path(), &symlink_root).expect("symlink");
            let r = fs_svc
                .create_sync(e.ws, e.me, create_input(&symlink_root, ""))
                .await;
            assert!(r.is_err(), "expected symlink local_path to be rejected");

            // 2. External secret files outside the synced folder.
            const SECRET: &str = "TOP_SECRET_EXTERNAL_CONTENT\n";
            let outside_secret = outside.path().join("secret.md");
            fs::write(&outside_secret, SECRET).expect("write");
            let outside_sub = outside.path().join("extsub");
            fs::create_dir_all(&outside_sub).expect("mkdir");
            let outside_sub_file = outside_sub.join("external.md");
            fs::write(&outside_sub_file, SECRET).expect("write");
            let outside_swap_target = outside.path().join("swap-target.md");
            fs::write(&outside_swap_target, SECRET).expect("write");

            // 3. A legitimate file plus file and directory symlinks pointing outside.
            let sync_tmp = tempfile::tempdir().expect("sync dir");
            let sync_dir = sync_tmp.path();
            fs::write(sync_dir.join("legit.md"), "# Legit\n\nSafe content.\n").expect("write");
            symlink(&outside_secret, sync_dir.join("leak.md")).expect("symlink");
            symlink(&outside_sub, sync_dir.join("linked-dir")).expect("symlink");
            // Vesper pages whose push targets collide with the symlinks.
            create_page(
                &e,
                "SecVault/leak",
                "Vesper overwrite attempt on file symlink\n",
            )
            .await;
            create_page(
                &e,
                "SecVault/linked-dir/external",
                "Vesper overwrite attempt via dir symlink\n",
            )
            .await;
            create_page(
                &e,
                "SecVault/linked-dir/created",
                "Vesper create attempt via dir symlink\n",
            )
            .await;

            let binding = fs_svc
                .create_sync(e.ws, e.me, create_input(sync_dir, "SecVault"))
                .await
                .expect("create sync");
            let (_, rep) = fs_svc.sync_now(e.ws, e.me, binding.id).await.expect("sync");
            assert_eq!(
                rep.pulled, 1,
                "expected only legit.md to be pulled, got {rep:?}"
            );
            assert!(
                rep.skipped >= 2,
                "expected symlinks to be skipped, got {rep:?}"
            );
            assert!(
                rep.errors.len() >= 3,
                "expected symlink push attempts to report errors, got {rep:?}"
            );

            // External files must NOT have been overwritten, and nothing created outside.
            for p in [&outside_secret, &outside_sub_file] {
                assert_eq!(
                    fs::read_to_string(p).expect("read"),
                    SECRET,
                    "external file {p:?} was modified"
                );
            }
            assert!(
                !outside_sub.join("created.md").exists(),
                "file created through directory symlink"
            );
            // Secret content must NOT have been pulled into Knowledge.
            for p in ["SecVault/leak", "SecVault/linked-dir/external"] {
                let body = page_body(&e, p).await.expect(p);
                assert!(
                    !body.contains("TOP_SECRET_EXTERNAL_CONTENT"),
                    "secret leaked into {p}"
                );
            }

            // 4. ResolveConflict against file-symlink and directory-symlink swaps.
            let swap_dir = sync_dir.join("Projects");
            fs::create_dir_all(&swap_dir).expect("mkdir");
            let swap_file = swap_dir.join("Swap.md");
            fs::write(&swap_file, "# Swap\n\nv1\n").expect("write");
            fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("baseline");
            fs::write(&swap_file, "# Swap\n\ndisk v2\n").expect("write");
            replace_page(&e, "SecVault/Projects/Swap", "# Swap\n\nvesper v2\n").await;
            fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("conflict sync");
            let conflicts = fs_svc
                .list_conflicts(e.ws, e.me, binding.id, "open")
                .await
                .expect("conflicts");
            assert_eq!(conflicts.len(), 1);
            let cid = conflicts[0].id;

            // 4a. Swap Swap.md for a file symlink pointing outside.
            fs::remove_file(&swap_file).expect("rm");
            symlink(&outside_swap_target, &swap_file).expect("symlink");
            assert!(
                fs_svc
                    .resolve_conflict(e.ws, e.me, cid, "use_local")
                    .await
                    .is_err()
            );
            assert!(
                fs_svc
                    .resolve_conflict(e.ws, e.me, cid, "use_vesper")
                    .await
                    .is_err()
            );
            assert_eq!(
                fs::read_to_string(&outside_swap_target).expect("read"),
                SECRET
            );

            // 4b. Swap the Projects directory itself for a directory symlink.
            fs::remove_file(&swap_file).ok();
            fs::remove_dir_all(&swap_dir).expect("rm dir");
            let outside_swap_file = outside_sub.join("Swap.md");
            fs::write(&outside_swap_file, SECRET).expect("write");
            symlink(&outside_sub, &swap_dir).expect("symlink");
            assert!(
                fs_svc
                    .resolve_conflict(e.ws, e.me, cid, "use_local")
                    .await
                    .is_err()
            );
            assert!(
                fs_svc
                    .resolve_conflict(e.ws, e.me, cid, "use_vesper")
                    .await
                    .is_err()
            );
            assert_eq!(
                fs::read_to_string(&outside_swap_file).expect("read"),
                SECRET
            );
        })
        .await;
    }

    #[tokio::test]
    async fn deletion_rename_and_edit_vs_delete_safety() {
        let Some(e) = setup().await else { return };
        Box::pin(async {
            let fs_svc = svc(&e);
            let tmp = tempfile::tempdir().expect("tempdir");
            let dir = tmp.path();
            let write_disk = |rel: &str, content: &str| {
                let full = dir.join(rel);
                fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
                fs::write(full, content).expect("write");
            };
            let disk_exists = |rel: &str| dir.join(rel).exists();

            write_disk("delete-on-disk.md", "# Delete On Disk\n\nBody A.\n");
            write_disk("rename-me.md", "# Rename Me\n\nBody B.\n");
            write_disk("delete-in-vesper.md", "# Delete In Vesper\n\nBody C.\n");
            write_disk(
                "disk-del-vesper-edit.md",
                "# Disk Del Vesper Edit\n\nInitial D.\n",
            );
            write_disk(
                "vesper-del-disk-edit.md",
                "# Vesper Del Disk Edit\n\nInitial E.\n",
            );

            let binding = fs_svc
                .create_sync(e.ws, e.me, create_input(dir, "DelVault"))
                .await
                .expect("create sync");
            let (_, rep) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("initial sync");
            assert!(
                rep.pulled == 5 && rep.errors.is_empty(),
                "expected 5 pulled, got {rep:?}"
            );

            // 1. Delete a synced disk file.
            fs::remove_file(dir.join("delete-on-disk.md")).expect("rm");
            // 2. Rename a synced disk file.
            fs::rename(dir.join("rename-me.md"), dir.join("renamed.md")).expect("rename");
            // 3. Delete a synced Vesper page.
            let del = page(&e, "DelVault/delete-in-vesper")
                .await
                .expect("page exists");
            e.svc
                .delete_page_as_user(e.ws, e.me, del.id)
                .await
                .expect("delete");
            // 4a. Delete on disk while Vesper edited -> Vesper edit wins.
            fs::remove_file(dir.join("disk-del-vesper-edit.md")).expect("rm");
            replace_page(
                &e,
                "DelVault/disk-del-vesper-edit",
                "# Disk Del Vesper Edit\n\nPreserved Vesper edit.\n",
            )
            .await;
            // 4b. Delete in Vesper while disk edited -> disk edit wins.
            let vdel = page(&e, "DelVault/vesper-del-disk-edit")
                .await
                .expect("page exists");
            e.svc
                .delete_page_as_user(e.ws, e.me, vdel.id)
                .await
                .expect("delete");
            write_disk(
                "vesper-del-disk-edit.md",
                "# Vesper Del Disk Edit\n\nPreserved disk edit.\n",
            );

            let (_, rep2) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("sync after edits");
            assert!(
                rep2.errors.is_empty(),
                "unexpected sync errors: {:?}",
                rep2.errors
            );
            assert_eq!(rep2.deleted, 3, "expected 3 deletions, got {rep2:?}");

            assert!(
                page(&e, "DelVault/delete-on-disk").await.is_none(),
                "deleted disk file's page was not removed"
            );
            assert!(
                !disk_exists("delete-on-disk.md"),
                "deleted disk file was resurrected"
            );
            assert!(
                page(&e, "DelVault/rename-me").await.is_none(),
                "zombie duplicate after rename"
            );
            assert!(
                !disk_exists("rename-me.md"),
                "old disk filename resurrected"
            );
            assert!(
                page(&e, "DelVault/renamed").await.is_some(),
                "renamed file not imported"
            );
            assert!(
                !disk_exists("delete-in-vesper.md"),
                "deleted page's disk file not removed"
            );
            assert!(
                page(&e, "DelVault/delete-in-vesper").await.is_none(),
                "deleted page re-imported"
            );
            let got = fs::read_to_string(dir.join("disk-del-vesper-edit.md")).expect("pushed back");
            assert!(got.contains("Preserved Vesper edit."), "{got:?}");
            let body = page_body(&e, "DelVault/vesper-del-disk-edit")
                .await
                .expect("re-imported");
            assert!(body.contains("Preserved disk edit."), "{body:?}");

            let (view3, rep3) = fs_svc
                .sync_now(e.ws, e.me, binding.id)
                .await
                .expect("stability");
            assert!(
                rep3.pulled == 0
                    && rep3.pushed == 0
                    && rep3.deleted == 0
                    && rep3.unchanged == 3
                    && view3.files_synced == 3,
                "expected stable 3 unchanged files, got rep={rep3:?} view={view3:?}"
            );
        })
        .await;
    }
}
