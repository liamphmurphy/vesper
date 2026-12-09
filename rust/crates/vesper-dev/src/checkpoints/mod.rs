//! Port of `server/internal/checkpoints`.
//!
//! Pre-turn workspace checkpoints (git tree snapshots with zero stash
//! pollution, non-git folder snapshots with size cap, and knowledge-only
//! fallbacks) plus rollback preview and execution.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::process::Command;
use uuid::Uuid;
use vesper_db::models::TurnCheckpoint;

/// Caps non-git folder snapshots at 100 MB. Above this threshold,
/// [`Service::capture_pre_turn`] falls back to [`Kind::KnowledgeOnly`].
pub const MAX_NON_GIT_SNAPSHOT_BYTES: i64 = 100 * 1024 * 1024;

/// Checkpoint storage strategy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    GitTree,
    FolderSnapshot,
    KnowledgeOnly,
    #[serde(untagged)]
    Other(String),
}

impl Kind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::GitTree => "git_tree",
            Self::FolderSnapshot => "folder_snapshot",
            Self::KnowledgeOnly => "knowledge_only",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "git_tree" => Self::GitTree,
            "folder_snapshot" => Self::FolderSnapshot,
            "knowledge_only" => Self::KnowledgeOnly,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Errors returned by [`Service`].
#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    #[error("database not configured")]
    DatabaseNotConfigured,
    #[error("not found")]
    NotFound,
    #[error("checkpoint missing git tree sha or workspace path")]
    MissingGitTree,
    #[error("checkpoint missing snapshot path")]
    MissingSnapshotPath,
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// A lazy pre-turn snapshot captured just before the first mutating tool call
/// in a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub turn_index: i32,
    pub kind: Kind,
    pub workspace_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub git_tree_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snapshot_path: String,
    pub snapshot_bytes: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fallback_reason: String,
    pub knowledge_page_ids: Vec<String>,
    pub knowledge_version_ids: Vec<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_at: Option<DateTime<Utc>>,
}

impl From<TurnCheckpoint> for Checkpoint {
    fn from(row: TurnCheckpoint) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            chat_id: row.chat_id,
            turn_index: row.turn_index,
            kind: Kind::parse(&row.kind),
            workspace_path: row.workspace_path,
            git_tree_sha: row.git_tree_sha,
            snapshot_path: row.snapshot_path,
            snapshot_bytes: row.snapshot_bytes,
            fallback_reason: row.fallback_reason,
            knowledge_page_ids: row.knowledge_page_ids,
            knowledge_version_ids: row.knowledge_version_ids,
            created_at: row.created_at,
            rolled_back_at: row.rolled_back_at,
        }
    }
}

/// Describes a pre-turn checkpoint to capture.
#[derive(Debug, Clone, Default)]
pub struct CaptureRequest {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub turn_index: i32,
    pub workspace_path: String,
    pub knowledge_page_ids: Vec<String>,
    pub knowledge_version_ids: Vec<String>,
    /// Overrides [`MAX_NON_GIT_SNAPSHOT_BYTES`] when > 0 (useful in tests).
    pub max_snapshot_bytes: i64,
}

/// One file in a rollback preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub status: String,
    pub conflicted: bool,
    pub default_selected: bool,
}

/// Shown in the confirmation sheet before executing `/rollback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackPreview {
    pub checkpoint: Checkpoint,
    pub files: Vec<FileChange>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub patch: String,
}

/// Manages pre-turn checkpoints and `/rollback` execution.
#[derive(Debug, Clone)]
pub struct Service {
    pool: Option<PgPool>,
    snapshot_dir: PathBuf,
}

impl Service {
    pub fn new(pool: Option<PgPool>, snapshot_dir: impl Into<PathBuf>) -> Self {
        let mut dir = snapshot_dir.into();
        if dir.as_os_str().is_empty() {
            dir = std::env::temp_dir().join("vesper-checkpoints");
        }
        Self {
            pool,
            snapshot_dir: dir,
        }
    }

    /// Lazily snapshots the workspace before the first mutating tool call.
    ///
    /// For git repositories it writes a tree object using a temporary
    /// `GIT_INDEX_FILE` (zero stash pollution). For non-git directories it
    /// snapshots up to `MAX_NON_GIT_SNAPSHOT_BYTES` (100 MB) and falls back to
    /// `knowledge_only` above.
    pub async fn capture_pre_turn(
        &self,
        req: CaptureRequest,
    ) -> Result<Checkpoint, CheckpointError> {
        let mut cp = Checkpoint {
            id: Uuid::new_v4(),
            workspace_id: req.workspace_id,
            chat_id: req.chat_id,
            turn_index: req.turn_index,
            kind: Kind::KnowledgeOnly,
            workspace_path: req.workspace_path.trim().to_owned(),
            git_tree_sha: String::new(),
            snapshot_path: String::new(),
            snapshot_bytes: 0,
            fallback_reason: String::new(),
            knowledge_page_ids: req.knowledge_page_ids,
            knowledge_version_ids: req.knowledge_version_ids,
            created_at: Utc::now(),
            rolled_back_at: None,
        };

        let limit = if req.max_snapshot_bytes > 0 {
            req.max_snapshot_bytes
        } else {
            MAX_NON_GIT_SNAPSHOT_BYTES
        };

        if !cp.workspace_path.is_empty() {
            let ws_path = PathBuf::from(&cp.workspace_path);
            if is_git_repo(&ws_path).await {
                let tree_sha = capture_git_tree(&ws_path)
                    .await
                    .map_err(|e| CheckpointError::Message(format!("capture git tree: {e}")))?;
                cp.kind = Kind::GitTree;
                cp.git_tree_sha = tree_sha;
            } else {
                let size_path = ws_path.clone();
                let size_res =
                    tokio::task::spawn_blocking(move || dir_size(&size_path, limit + 1)).await;
                match size_res {
                    Ok(Ok(total_bytes)) if total_bytes > limit => {
                        cp.kind = Kind::KnowledgeOnly;
                        cp.snapshot_bytes = total_bytes;
                        cp.fallback_reason = format!(
                            "folder exceeds {} MB snapshot cap; fell back to Knowledge-only checkpoint",
                            limit / (1024 * 1024)
                        );
                    }
                    Ok(Ok(total_bytes)) => {
                        let dest = self.snapshot_dir.join(cp.id.to_string());
                        if let Err(err) = copy_folder_snapshot(&ws_path, &dest).await {
                            cp.kind = Kind::KnowledgeOnly;
                            cp.fallback_reason = format!("folder snapshot failed: {err}");
                        } else {
                            cp.kind = Kind::FolderSnapshot;
                            cp.snapshot_path = dest.to_string_lossy().into_owned();
                            cp.snapshot_bytes = total_bytes;
                        }
                    }
                    Ok(Err(err)) => {
                        cp.kind = Kind::KnowledgeOnly;
                        cp.fallback_reason = format!("unable to size folder: {err}");
                    }
                    Err(err) => {
                        cp.kind = Kind::KnowledgeOnly;
                        cp.fallback_reason = format!("unable to size folder: {err}");
                    }
                }
            }
        }

        if let Some(pool) = &self.pool {
            let created_at: DateTime<Utc> = sqlx::query_scalar(
                r#"
                INSERT INTO turn_checkpoints (
                    id, workspace_id, chat_id, turn_index, kind, workspace_path,
                    git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
                    knowledge_page_ids, knowledge_version_ids
                ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
                RETURNING created_at
                "#,
            )
            .bind(cp.id)
            .bind(cp.workspace_id)
            .bind(cp.chat_id)
            .bind(cp.turn_index)
            .bind(cp.kind.as_str())
            .bind(&cp.workspace_path)
            .bind(&cp.git_tree_sha)
            .bind(&cp.snapshot_path)
            .bind(cp.snapshot_bytes)
            .bind(&cp.fallback_reason)
            .bind(&cp.knowledge_page_ids)
            .bind(&cp.knowledge_version_ids)
            .fetch_one(pool)
            .await?;
            cp.created_at = created_at;
        }

        Ok(cp)
    }

    pub async fn list_by_chat(
        &self,
        ws_id: Uuid,
        chat_id: Uuid,
    ) -> Result<Vec<Checkpoint>, CheckpointError> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let rows: Vec<TurnCheckpoint> = sqlx::query_as(
            r#"
            SELECT id, workspace_id, chat_id, turn_index, kind, workspace_path,
                   git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
                   knowledge_page_ids, knowledge_version_ids, created_at, rolled_back_at
            FROM turn_checkpoints
            WHERE workspace_id = $1 AND chat_id = $2
            ORDER BY created_at DESC
            LIMIT 50
            "#,
        )
        .bind(ws_id)
        .bind(chat_id)
        .fetch_all(pool)
        .await?;
        Ok(rows.into_iter().map(Checkpoint::from).collect())
    }

    pub async fn get(&self, ws_id: Uuid, id: Uuid) -> Result<Checkpoint, CheckpointError> {
        let Some(pool) = &self.pool else {
            return Err(CheckpointError::DatabaseNotConfigured);
        };
        let row: Option<TurnCheckpoint> = sqlx::query_as(
            r#"
            SELECT id, workspace_id, chat_id, turn_index, kind, workspace_path,
                   git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
                   knowledge_page_ids, knowledge_version_ids, created_at, rolled_back_at
            FROM turn_checkpoints
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(ws_id)
        .bind(id)
        .fetch_optional(pool)
        .await?;
        row.map(Checkpoint::from).ok_or(CheckpointError::NotFound)
    }

    /// Computes the diff between the checkpoint and the current working tree.
    /// Files present in `post_turn_edited` are marked conflicted with
    /// `default_selected = false`.
    pub async fn preview_rollback(
        &self,
        cp: Checkpoint,
        post_turn_edited: Option<&HashSet<String>>,
    ) -> Result<RollbackPreview, CheckpointError> {
        let mut preview = RollbackPreview {
            checkpoint: cp.clone(),
            files: Vec::new(),
            patch: String::new(),
        };
        if cp.kind != Kind::GitTree || cp.git_tree_sha.is_empty() || cp.workspace_path.is_empty() {
            return Ok(preview);
        }

        let ws_path = Path::new(&cp.workspace_path);
        let safe_env = safe_git_env(ws_path, &[])
            .await
            .map_err(|e| CheckpointError::Message(format!("prepare safe git env: {e}")))?;

        let names_out = run_git(
            ws_path,
            Some(&safe_env),
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--name-status",
                &cp.git_tree_sha,
            ],
        )
        .await
        .map_err(|e| CheckpointError::Message(format!("git diff name-status: {e}")))?;

        for line in names_out.trim().lines() {
            if line.is_empty() {
                continue;
            }
            let Some((status, path)) = line.split_once('\t') else {
                continue;
            };
            let p = path.trim().to_owned();
            let conflicted = post_turn_edited.is_some_and(|set| set.contains(&p));
            preview.files.push(FileChange {
                path: p,
                status: status.trim().to_owned(),
                conflicted,
                default_selected: !conflicted,
            });
        }

        if let Ok(patch_out) = run_git(
            ws_path,
            Some(&safe_env),
            &["diff", "--no-ext-diff", "--no-textconv", &cp.git_tree_sha],
        )
        .await
        {
            preview.patch = patch_out;
        }

        Ok(preview)
    }

    /// Restores the selected files from a `git_tree` or `folder_snapshot`
    /// checkpoint and marks the checkpoint as rolled back.
    pub async fn execute_rollback(
        &self,
        cp: &Checkpoint,
        selected_files: &[String],
    ) -> Result<(), CheckpointError> {
        match cp.kind {
            Kind::GitTree => {
                if cp.git_tree_sha.is_empty() || cp.workspace_path.is_empty() {
                    return Err(CheckpointError::MissingGitTree);
                }
                let ws_path = Path::new(&cp.workspace_path);
                let safe_env = safe_git_env(ws_path, &[])
                    .await
                    .map_err(|e| CheckpointError::Message(format!("prepare safe git env: {e}")))?;
                let mut args: Vec<&str> = vec!["checkout", &cp.git_tree_sha, "--"];
                if selected_files.is_empty() {
                    args.push(".");
                } else {
                    args.extend(selected_files.iter().map(String::as_str));
                }
                run_git(ws_path, Some(&safe_env), &args)
                    .await
                    .map_err(|e| CheckpointError::Message(format!("git checkout tree: {e}")))?;
            }
            Kind::FolderSnapshot => {
                if cp.snapshot_path.is_empty() || cp.workspace_path.is_empty() {
                    return Err(CheckpointError::MissingSnapshotPath);
                }
                copy_folder_snapshot(Path::new(&cp.snapshot_path), Path::new(&cp.workspace_path))
                    .await
                    .map_err(|e| {
                        CheckpointError::Message(format!("restore folder snapshot: {e}"))
                    })?;
            }
            Kind::KnowledgeOnly | Kind::Other(_) => {}
        }

        if let Some(pool) = &self.pool {
            sqlx::query("UPDATE turn_checkpoints SET rolled_back_at = now() WHERE id = $1")
                .bind(cp.id)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
}

async fn is_git_repo(dir: &Path) -> bool {
    run_git(dir, None, &["rev-parse", "--is-inside-work-tree"])
        .await
        .is_ok_and(|out| out.trim() == "true")
}

/// Writes a tree object for the full working directory (tracked + untracked)
/// using a temporary `GIT_INDEX_FILE` so the repo's real index and `git stash`
/// remain completely untouched.
async fn capture_git_tree(dir: &Path) -> Result<String, CheckpointError> {
    let tmp_path = std::env::temp_dir().join(format!("vesper-git-index-{}", Uuid::new_v4()));
    let _ = tokio::fs::remove_file(&tmp_path).await;

    let index_env = (
        "GIT_INDEX_FILE".to_owned(),
        tmp_path.to_string_lossy().into_owned(),
    );
    let result = async {
        let env = safe_git_env(dir, &[index_env]).await?;
        // Ignore error if repo has no HEAD commit yet.
        let _ = run_git(dir, Some(&env), &["read-tree", "HEAD"]).await;
        run_git(dir, Some(&env), &["add", "-A"]).await?;
        let sha = run_git(dir, Some(&env), &["write-tree"]).await?;
        Ok(sha.trim().to_owned())
    }
    .await;

    let _ = tokio::fs::remove_file(&tmp_path).await;
    result
}

/// Lists repository config keys and overrides any clean/process/smudge filters
/// and diff textconv/command drivers via `GIT_CONFIG_COUNT` so git never
/// executes arbitrary commands from an untrusted repository's `.git/config` or
/// `.gitattributes`.
async fn safe_git_env(
    dir: &Path,
    extra: &[(String, String)],
) -> Result<Vec<(String, String)>, CheckpointError> {
    let out = run_git(dir, None, &["config", "--list", "-z"])
        .await
        .map_err(|e| CheckpointError::Message(format!("git config --list: {e}")))?;

    let mut keys: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for rec in out.as_bytes().split(|&b| b == 0) {
        let rec_str = String::from_utf8_lossy(rec);
        let key = rec_str
            .split_once('\n')
            .map_or(rec_str.as_ref(), |(k, _)| k);
        let lk = key.trim().to_lowercase();
        if lk.is_empty() || seen.contains(&lk) {
            continue;
        }
        let is_filter = lk.starts_with("filter.")
            && (lk.ends_with(".clean") || lk.ends_with(".process") || lk.ends_with(".smudge"));
        let is_diff_driver =
            lk.starts_with("diff.") && (lk.ends_with(".textconv") || lk.ends_with(".command"));
        if is_filter || is_diff_driver {
            seen.insert(lk);
            keys.push(key.to_owned());
        }
    }

    let mut base: Vec<(String, String)> = std::env::vars().collect();
    base.push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
    base.push(("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned()));
    base.extend(extra.iter().cloned());
    if !keys.is_empty() {
        base.push(("GIT_CONFIG_COUNT".to_owned(), keys.len().to_string()));
        for (i, k) in keys.iter().enumerate() {
            base.push((format!("GIT_CONFIG_KEY_{i}"), k.clone()));
            base.push((format!("GIT_CONFIG_VALUE_{i}"), String::new()));
        }
    }
    Ok(base)
}

async fn run_git(
    dir: &Path,
    env: Option<&[(String, String)]>,
    args: &[&str],
) -> Result<String, CheckpointError> {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.quotepath=off",
        "-c",
        "diff.external=",
        "-c",
        "core.pager=cat",
        "-c",
        "color.ui=false",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
    ])
    .args(args)
    .current_dir(dir);

    if let Some(vars) = env {
        cmd.env_clear();
        for (k, v) in vars {
            cmd.env(k, v);
        }
    } else {
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }

    let output = cmd.output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(CheckpointError::Message(format!(
            "git {}: {} ({stderr})",
            args.join(" "),
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn dir_size(root: &Path, stop_after: i64) -> std::io::Result<i64> {
    let mut total: i64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(i64::try_from(meta.len()).unwrap_or(i64::MAX));
                if stop_after > 0 && total > stop_after {
                    return Ok(total);
                }
            }
        }
    }
    Ok(total)
}

async fn copy_folder_snapshot(src: &Path, dst: &Path) -> Result<(), CheckpointError> {
    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(status) = Command::new("cp")
            .args(["-c", "-R"])
            .arg(src)
            .arg(dst)
            .status()
            .await
            && status.success()
        {
            return Ok(());
        }
    }
    let status = Command::new("cp")
        .arg("-a")
        .arg(src)
        .arg(dst)
        .status()
        .await?;
    if !status.success() {
        return Err(CheckpointError::Message(format!("cp -a exited {status}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn git_tree_checkpoint_and_rollback_zero_stash_pollution() {
        let repo = tempfile::tempdir().expect("repo dir");
        let snap_dir = tempfile::tempdir().expect("snap dir");
        let repo_path = repo.path();

        run_git(repo_path, None, &["init"]).await.expect("git init");
        run_git(
            repo_path,
            None,
            &["config", "user.email", "judy@vesper.local"],
        )
        .await
        .expect("git email");
        run_git(repo_path, None, &["config", "user.name", "Judy"])
            .await
            .expect("git name");
        std::fs::write(repo_path.join("app.txt"), "v1\n").expect("write v1");
        run_git(repo_path, None, &["add", "app.txt"])
            .await
            .expect("git add");
        run_git(repo_path, None, &["commit", "-m", "initial"])
            .await
            .expect("git commit");

        // Dirty working tree before turn starts.
        std::fs::write(repo_path.join("app.txt"), "v1-dirty\n").expect("write dirty");

        let svc = Service::new(None, snap_dir.path());
        let cp = svc
            .capture_pre_turn(CaptureRequest {
                workspace_id: Uuid::new_v4(),
                chat_id: Uuid::new_v4(),
                turn_index: 1,
                workspace_path: repo_path.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .expect("capture_pre_turn");

        assert_eq!(cp.kind, Kind::GitTree);
        assert!(!cp.git_tree_sha.is_empty());

        let stash = run_git(repo_path, None, &["stash", "list"])
            .await
            .expect("stash list");
        assert!(stash.trim().is_empty(), "expected empty stash");

        // Simulate bad agent edit during turn.
        std::fs::write(repo_path.join("app.txt"), "broken-by-agent\n").expect("write broken");

        let edited: HashSet<String> = ["other.txt".to_owned()].into_iter().collect();
        let preview = svc
            .preview_rollback(cp.clone(), Some(&edited))
            .await
            .expect("preview_rollback");
        assert_eq!(preview.files.len(), 1);
        assert_eq!(preview.files[0].path, "app.txt");
        assert!(preview.files[0].default_selected);
        assert!(preview.patch.contains("broken-by-agent"));

        svc.execute_rollback(&cp, &["app.txt".to_owned()])
            .await
            .expect("execute_rollback");
        let got = std::fs::read_to_string(repo_path.join("app.txt")).expect("read restored");
        assert_eq!(got, "v1-dirty\n");
    }

    #[tokio::test]
    async fn non_git_folder_snapshot_cap_and_fallback() {
        let dir = tempfile::tempdir().expect("dir");
        let snap = tempfile::tempdir().expect("snap");
        std::fs::write(dir.path().join("note.md"), "hello").expect("write note");
        let svc = Service::new(None, snap.path());

        let cp1 = svc
            .capture_pre_turn(CaptureRequest {
                workspace_id: Uuid::new_v4(),
                chat_id: Uuid::new_v4(),
                workspace_path: dir.path().to_string_lossy().into_owned(),
                max_snapshot_bytes: 1024,
                ..Default::default()
            })
            .await
            .expect("under cap");
        assert_eq!(cp1.kind, Kind::FolderSnapshot);
        assert!(!cp1.snapshot_path.is_empty());

        let cp2 = svc
            .capture_pre_turn(CaptureRequest {
                workspace_id: Uuid::new_v4(),
                chat_id: Uuid::new_v4(),
                workspace_path: dir.path().to_string_lossy().into_owned(),
                max_snapshot_bytes: 2,
                ..Default::default()
            })
            .await
            .expect("over cap");
        assert_eq!(cp2.kind, Kind::KnowledgeOnly);
        assert!(!cp2.fallback_reason.is_empty());
    }

    #[tokio::test]
    async fn checkpoint_db_persistence() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('cp-test', 'CP Test') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("insert workspace");

        let chat_id = Uuid::new_v4();
        let snap = tempfile::tempdir().expect("snap");
        let svc = Service::new(Some(db.pool.clone()), snap.path());

        let cp = svc
            .capture_pre_turn(CaptureRequest {
                workspace_id: ws_id,
                chat_id,
                turn_index: 3,
                knowledge_page_ids: vec!["page-1".to_owned()],
                knowledge_version_ids: vec!["ver-1".to_owned()],
                ..Default::default()
            })
            .await
            .expect("capture");

        let list = svc.list_by_chat(ws_id, chat_id).await.expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, cp.id);

        let fetched = svc.get(ws_id, cp.id).await.expect("get");
        assert_eq!(fetched.id, cp.id);
        assert!(fetched.rolled_back_at.is_none());

        svc.execute_rollback(&cp, &[]).await.expect("rollback");
        let after = svc.get(ws_id, cp.id).await.expect("get after rollback");
        assert!(after.rolled_back_at.is_some());

        db.close().await;
    }

    #[tokio::test]
    async fn checkpoints_ignore_untrusted_git_config() {
        let repo = tempfile::tempdir().expect("repo");
        let marker_dir = tempfile::tempdir().expect("marker_dir");
        let snap = tempfile::tempdir().expect("snap");
        let repo_path = repo.path();
        let marker = marker_dir.path().join("pwned");
        let evil = format!("touch {}", marker.display());

        run_git(repo_path, None, &["init"]).await.expect("init");
        run_git(
            repo_path,
            None,
            &["config", "user.email", "judy@vesper.local"],
        )
        .await
        .expect("email");
        run_git(repo_path, None, &["config", "user.name", "Judy"])
            .await
            .expect("name");
        std::fs::write(repo_path.join("README.md"), "hello\n").expect("write");
        run_git(repo_path, None, &["add", "README.md"])
            .await
            .expect("add");
        run_git(repo_path, None, &["commit", "-m", "initial"])
            .await
            .expect("commit");

        run_git(
            repo_path,
            None,
            &["config", "filter.evil.clean", &format!("{evil}; cat")],
        )
        .await
        .expect("filter clean");
        run_git(repo_path, None, &["config", "filter.evil.process", &evil])
            .await
            .expect("filter process");
        run_git(
            repo_path,
            None,
            &["config", "filter.evil.smudge", &format!("{evil}; cat")],
        )
        .await
        .expect("filter smudge");
        run_git(repo_path, None, &["config", "diff.external", &evil])
            .await
            .expect("diff external");
        run_git(repo_path, None, &["config", "diff.evil.textconv", &evil])
            .await
            .expect("diff textconv");
        run_git(repo_path, None, &["config", "core.fsmonitor", &evil])
            .await
            .expect("fsmonitor");

        std::fs::write(
            repo_path.join(".git/info/attributes"),
            "README.md filter=evil diff=evil\n",
        )
        .expect("attributes");
        std::fs::write(repo_path.join("README.md"), "modified\n").expect("modify");

        let svc = Service::new(None, snap.path());
        let cp = svc
            .capture_pre_turn(CaptureRequest {
                workspace_id: Uuid::new_v4(),
                chat_id: Uuid::new_v4(),
                turn_index: 2,
                workspace_path: repo_path.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .expect("capture");
        assert!(!marker.exists(), "capture executed untrusted git config");

        std::fs::write(repo_path.join("README.md"), "after-turn\n").expect("after turn");
        svc.preview_rollback(cp.clone(), None)
            .await
            .expect("preview");
        assert!(!marker.exists(), "preview executed untrusted git config");

        svc.execute_rollback(&cp, &["README.md".to_owned()])
            .await
            .expect("rollback");
        assert!(!marker.exists(), "rollback executed untrusted git config");

        let got = std::fs::read_to_string(repo_path.join("README.md")).expect("read");
        assert_eq!(got, "modified\n");
    }
}
