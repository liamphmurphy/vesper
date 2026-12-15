//! Client-owned folder bindings and legacy conflict records. Paths are opaque to the server.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use sqlx::PgPool;

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{KnowledgeFolderSync, KnowledgeFolderSyncConflict};

use super::queries::db;
use super::service::Service;
use super::vault_plan::go_clean;
pub const SYNC_DIRECTION_BIDIRECTIONAL: &str = "bidirectional";
pub const SYNC_DIRECTION_PULL_ONLY: &str = "pull_only";
pub const SYNC_DIRECTION_PUSH_ONLY: &str = "push_only";

pub const CONFLICT_POLICY_KEEP_BOTH: &str = "keep_both";
pub const CONFLICT_POLICY_LOCAL_WINS: &str = "local_wins";
pub const CONFLICT_POLICY_VESPER_WINS: &str = "vesper_wins";

const SYNC_COLS: &str = "id, workspace_id, user_id, local_path, knowledge_prefix, direction, conflict_policy, enabled, files_synced, last_synced_at, last_error, created_at, updated_at";
const CONFLICT_COLS: &str = "id, sync_id, workspace_id, user_id, rel_path, conflict_path, page_id, disk_hash, vesper_hash, status, created_at, resolved_at";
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
}

impl FolderSyncService {
    pub fn new(wiki: Service) -> Self {
        Self { wiki }
    }

    fn pool(&self) -> &PgPool {
        &self.wiki.pool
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

    /// Legacy HTTP and MCP callers must never run a client path on the server.
    pub async fn sync_now(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<(FolderSyncView, FolderSyncReport), AppError> {
        self.get_sync(ws, user, id).await?;
        Err(AppError::conflict(
            "Run Sync Now in the Mac client that owns this folder",
        ))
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
        // The server holds no file content for a conflict: resolving only records
        // the person's choice, and the Mac client's next 3-way pass re-pulls or
        // re-pushes the file as the watermarks dictate.
        let next = match resolution.trim() {
            "dismiss" => "dismissed",
            "use_local" => "resolved_local",
            "use_vesper" => "resolved_vesper",
            other => {
                return Err(AppError::invalid(
                    "resolution",
                    format!("unknown resolution {other:?}; use dismiss, use_local or use_vesper"),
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
    Ok(())
}

fn clean_local_sync_dir(raw: &str) -> Result<String, AppError> {
    let path = raw.trim();
    if !path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Err(AppError::invalid(
            "local_path",
            "choose an absolute client folder path",
        ));
    }
    let path = go_clean(path);
    check_forbidden_local_sync_dir(&path)?;
    Ok(path)
}

pub(crate) fn clean_knowledge_prefix(raw: &str) -> String {
    raw.replace('\\', "/").trim().trim_matches('/').to_owned()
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
    use super::*;
    use crate::wiki::test_support::setup;

    #[test]
    fn reject_unsafe_bindings() {
        for path in ["/", "/etc", "~/Documents", "/Users/test/../", "relative"] {
            assert!(clean_local_sync_dir(path).is_err());
        }
    }

    #[tokio::test]
    async fn client_binding_never_opens_server_disk() {
        let Some(e) = setup().await else { return };
        let service = FolderSyncService::new(e.svc.clone());
        let binding = service
            .create_sync(
                e.ws,
                e.me,
                FolderSyncCreateInput {
                    local_path: format!("/Users/client/{}/Vault", Uuid::new_v4()),
                    ..Default::default()
                },
            )
            .await
            .expect("the client folder need not exist on this server");
        assert!(
            service
                .sync_now(e.ws, e.me, binding.id)
                .await
                .unwrap_err()
                .to_string()
                .contains("client")
        );
        assert_eq!(
            service.list_syncs(e.ws, e.me).await.unwrap()[0].last_synced_at,
            None
        );
        service.delete_sync(e.ws, e.me, binding.id).await.unwrap();

        e.db.close().await;
    }

    #[tokio::test]
    async fn resolve_conflict_records_each_choice_and_rejects_unknown() {
        let Some(e) = setup().await else { return };
        let service = FolderSyncService::new(e.svc.clone());
        let binding = service
            .create_sync(
                e.ws,
                e.me,
                FolderSyncCreateInput {
                    local_path: format!("/Users/client/{}/Vault", Uuid::new_v4()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut ids = Vec::new();
        for _ in 0..3 {
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO knowledge_folder_sync_conflicts \
                 (sync_id, workspace_id, user_id, rel_path, conflict_path, disk_hash, vesper_hash) \
                 VALUES ($1, $2, $3, 'a.md', 'a.vesper-conflict-1.md', 'd', 'v') RETURNING id",
            )
            .bind(binding.id)
            .bind(e.ws)
            .bind(e.me)
            .fetch_one(service.pool())
            .await
            .unwrap();
            ids.push(id);
        }
        let bogus = service.resolve_conflict(e.ws, e.me, ids[0], "merge").await;
        assert!(bogus.is_err());
        for (id, (choice, status)) in ids.iter().zip([
            ("use_local", "resolved_local"),
            ("use_vesper", "resolved_vesper"),
            ("dismiss", "dismissed"),
        ]) {
            let view = service
                .resolve_conflict(e.ws, e.me, *id, choice)
                .await
                .unwrap();
            assert_eq!(view.status, status);
        }
        e.db.close().await;
    }
}
