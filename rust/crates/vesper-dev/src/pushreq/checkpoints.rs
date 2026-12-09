//! Checkpoint containment verification and cleanup, ported from
//! `server/internal/pushreq/checkpoints.go`.

use std::collections::{HashMap, HashSet};

use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::models::{ChatCodeReview, PushRequest, RunCheckpoint};

use super::github::{CompareFile, GitHub, PushReqError, parse_repo};
use super::refs::checkpoint_refs;

const COMPARE_FILES_LIMIT: usize = 300;

/// Identifies a pull request whose head commit is checked against open
/// checkpoints before they may be deleted.
#[derive(Debug, Clone, Default)]
pub struct CheckpointTarget {
    pub owner: String,
    pub name: String,
    pub repo_url: String,
    pub pr_url: String,
    pub pr_branch: String,
    pub pr_head_sha: String,
    pub run_id: Option<Uuid>,
    pub clean_head: bool,
    pub is_ticket: bool,
    pub skip_already_checked: bool,
}

/// Reports whether every change in `ckpt` (whose live remote tip is `ckpt_sha`)
/// is provably contained in `target.pr_head_sha`.
pub async fn checkpoint_contained(
    gh: &GitHub,
    target: &CheckpointTarget,
    ckpt: &RunCheckpoint,
    ckpt_sha: &str,
    recovered_by_target: bool,
) -> Result<bool, PushReqError> {
    if target.pr_head_sha.is_empty() || ckpt_sha.is_empty() {
        return Ok(false);
    }
    // Level 1: exact commit match.
    if ckpt_sha == target.pr_head_sha {
        return Ok(true);
    }

    // Level 2: strict ancestor.
    let cmp = match gh
        .compare(&target.owner, &target.name, &target.pr_head_sha, ckpt_sha)
        .await
    {
        Ok(c) => c,
        Err(PushReqError::NotFound) => return Ok(false),
        Err(e) => return Err(e),
    };
    if cmp.status == "identical" || (cmp.status == "behind" && cmp.ahead_by == 0) {
        return Ok(true);
    }

    // Level 3: identical tree snapshot.
    let mut pr_tree = cmp.base_commit.commit.tree.sha.clone();
    if pr_tree.is_empty() {
        match gh
            .commit_tree_sha(&target.owner, &target.name, &target.pr_head_sha)
            .await
        {
            Ok(t) => pr_tree = t,
            Err(PushReqError::NotFound) => return Ok(false),
            Err(e) => return Err(e),
        }
    }
    let ckpt_tree = if let (Some(tree), Some(commit)) =
        (ckpt.tree_sha.as_deref(), ckpt.commit_sha.as_deref())
        && !tree.is_empty()
        && commit == ckpt_sha
    {
        tree.to_owned()
    } else if let Some(last) = cmp.commits.last()
        && last.sha == ckpt_sha
        && !last.commit.tree.sha.is_empty()
    {
        last.commit.tree.sha.clone()
    } else {
        match gh
            .commit_tree_sha(&target.owner, &target.name, ckpt_sha)
            .await
        {
            Ok(t) => t,
            Err(PushReqError::NotFound) => return Ok(false),
            Err(e) => return Err(e),
        }
    };
    let merge_base_tree = &cmp.merge_base_commit.commit.tree.sha;
    if !ckpt_tree.is_empty() && !pr_tree.is_empty() && ckpt_tree == pr_tree {
        return Ok(true);
    }
    if !ckpt_tree.is_empty() && !merge_base_tree.is_empty() && ckpt_tree == *merge_base_tree {
        return Ok(true);
    }

    // Level 4: diverged.
    if cmp.status != "diverged"
        || cmp.merge_base_commit.sha.is_empty()
        || cmp.files.is_empty()
        || cmp.files.len() >= COMPARE_FILES_LIMIT
    {
        return Ok(false);
    }
    let rev = match gh
        .compare(&target.owner, &target.name, ckpt_sha, &target.pr_head_sha)
        .await
    {
        Ok(r) => r,
        Err(PushReqError::NotFound) => return Ok(false),
        Err(e) => return Err(e),
    };
    if rev.files.len() >= COMPARE_FILES_LIMIT
        || rev.merge_base_commit.sha != cmp.merge_base_commit.sha
    {
        return Ok(false);
    }

    let mut rev_by_path: HashMap<&str, &CompareFile> = HashMap::with_capacity(rev.files.len());
    let mut rev_removed: HashSet<&str> = HashSet::with_capacity(rev.files.len());
    for rf in &rev.files {
        rev_by_path.insert(rf.filename.as_str(), rf);
        if rf.status == "removed" {
            rev_removed.insert(rf.filename.as_str());
        } else if rf.status == "renamed" && !rf.previous_filename.is_empty() {
            rev_removed.insert(rf.previous_filename.as_str());
        }
    }

    if files_exact_match(&cmp.files, &rev_by_path, &rev_removed) {
        return Ok(true);
    }

    let same_workstream = target.is_ticket
        || ckpt.has_uncommitted
        || (!ckpt.source_branch.is_empty() && ckpt.source_branch == target.pr_branch);
    if target.clean_head
        && recovered_by_target
        && same_workstream
        && files_accounted_for(&cmp.files, &rev_by_path, &rev_removed)
    {
        return Ok(true);
    }

    Ok(false)
}

fn files_exact_match(
    ckpt_files: &[CompareFile],
    rev_by_path: &HashMap<&str, &CompareFile>,
    rev_removed: &HashSet<&str>,
) -> bool {
    for f in ckpt_files {
        match f.status.as_str() {
            "removed" => {
                let exists_not_removed = rev_by_path
                    .get(f.filename.as_str())
                    .is_some_and(|rf| rf.status != "removed");
                if !rev_removed.contains(f.filename.as_str()) || exists_not_removed {
                    return false;
                }
            }
            "renamed" => {
                let Some(rf) = rev_by_path.get(f.filename.as_str()) else {
                    return false;
                };
                if rf.status == "removed" || f.sha.is_empty() || rf.sha != f.sha {
                    return false;
                }
                if f.previous_filename.is_empty()
                    || !rev_removed.contains(f.previous_filename.as_str())
                {
                    return false;
                }
            }
            _ => {
                let Some(rf) = rev_by_path.get(f.filename.as_str()) else {
                    return false;
                };
                if rf.status == "removed" || f.sha.is_empty() || rf.sha != f.sha {
                    return false;
                }
            }
        }
    }
    true
}

fn files_accounted_for(
    ckpt_files: &[CompareFile],
    rev_by_path: &HashMap<&str, &CompareFile>,
    rev_removed: &HashSet<&str>,
) -> bool {
    for f in ckpt_files {
        match f.status.as_str() {
            "removed" => {
                let exists_not_removed = rev_by_path
                    .get(f.filename.as_str())
                    .is_some_and(|rf| rf.status != "removed");
                if !rev_removed.contains(f.filename.as_str()) || exists_not_removed {
                    return false;
                }
            }
            "renamed" => {
                let Some(rf) = rev_by_path.get(f.filename.as_str()) else {
                    return false;
                };
                if rf.status == "removed" {
                    return false;
                }
                if f.previous_filename.is_empty()
                    || !rev_removed.contains(f.previous_filename.as_str())
                {
                    return false;
                }
            }
            _ => {
                let Some(rf) = rev_by_path.get(f.filename.as_str()) else {
                    return false;
                };
                if rf.status == "removed" {
                    return false;
                }
            }
        }
    }
    true
}

fn recovery_chain(target_run_id: Option<Uuid>, ckpts: &[RunCheckpoint]) -> HashSet<Uuid> {
    let mut out = HashSet::new();
    let Some(target) = target_run_id else {
        return out;
    };
    let mut runs = HashSet::from([target]);
    for _ in 0..ckpts.len() {
        let mut added = false;
        for ckpt in ckpts {
            if out.contains(&ckpt.id) {
                continue;
            }
            if let Some(rec) = ckpt.recovered_by_run_id
                && runs.contains(&rec)
            {
                out.insert(ckpt.id);
                if let Some(rid) = ckpt.run_id
                    && runs.insert(rid)
                {
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }
    out
}

async fn find_checkpoint(
    gh: &GitHub,
    owner: &str,
    name: &str,
    stored: &str,
) -> Result<Option<(String, String)>, PushReqError> {
    for r in checkpoint_refs(stored) {
        let sha = gh.ref_sha(owner, name, &r).await?;
        if !sha.is_empty() {
            return Ok(Some((r, sha)));
        }
    }
    Ok(None)
}

async fn mark_checkpoint_cleaned(pool: &PgPool, ckpt: &RunCheckpoint) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE run_checkpoints SET deleted_at = now() WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(ckpt.id)
    .execute(pool)
    .await?;

    if let Some(chat_id) = ckpt.chat_id {
        let _ = sqlx::query(
            "UPDATE chat_repositories SET checkpoint_branch = NULL WHERE chat_id = $1 AND repo_url = $2 AND checkpoint_branch = $3",
        )
        .bind(chat_id)
        .bind(&ckpt.repo_url)
        .bind(&ckpt.branch)
        .execute(pool)
        .await;
    }
    if let Some(run_id) = ckpt.run_id {
        let _ = sqlx::query(
            "UPDATE runs SET checkpoint_branch = NULL WHERE id = $1 AND checkpoint_branch = $2",
        )
        .bind(run_id)
        .bind(&ckpt.branch)
        .execute(pool)
        .await;
    }
    Ok(())
}

/// Checks each checkpoint against `target`, deletes verified remote checkpoint
/// refs, marks them deleted in Postgres, and emits a `checkpoint_deleted`
/// lifecycle event.
pub async fn cleanup_checkpoints(
    gh: &GitHub,
    pool: &PgPool,
    target: &CheckpointTarget,
    ckpts: &[RunCheckpoint],
) -> (Vec<String>, Vec<String>) {
    if ckpts.is_empty() || target.pr_head_sha.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let recovered = recovery_chain(target.run_id, ckpts);
    let mut deleted = Vec::new();
    let mut errors = Vec::new();

    for ckpt in ckpts {
        let Some((co, cn)) = parse_repo(&ckpt.repo_url) else {
            continue;
        };
        if !co.eq_ignore_ascii_case(&target.owner) || !cn.eq_ignore_ascii_case(&target.name) {
            continue;
        }
        if target.skip_already_checked
            && ckpt.last_checked_pr_sha.as_deref() == Some(target.pr_head_sha.as_str())
        {
            continue;
        }
        let found = match find_checkpoint(gh, &target.owner, &target.name, &ckpt.branch).await {
            Ok(f) => f,
            Err(e) => {
                errors.push(e.to_string());
                continue;
            }
        };
        let Some((ckpt_ref, ckpt_sha)) = found else {
            if let Err(e) = mark_checkpoint_cleaned(pool, ckpt).await {
                errors.push(e.to_string());
            }
            continue;
        };
        let contained =
            match checkpoint_contained(gh, target, ckpt, &ckpt_sha, recovered.contains(&ckpt.id))
                .await
            {
                Ok(c) => c,
                Err(e) => {
                    errors.push(e.to_string());
                    continue;
                }
            };
        if !contained {
            let _ = sqlx::query(
                "UPDATE run_checkpoints SET last_checked_pr_sha = $2 WHERE id = $1 AND deleted_at IS NULL",
            )
            .bind(ckpt.id)
            .bind(&target.pr_head_sha)
            .execute(pool)
            .await;
            continue;
        }
        if let Err(e) = gh.delete_ref(&target.owner, &target.name, &ckpt_ref).await {
            errors.push(e.to_string());
            continue;
        }
        if let Err(e) = mark_checkpoint_cleaned(pool, ckpt).await {
            errors.push(e.to_string());
            continue;
        }
        if let Some(event_run_id) = target.run_id.or(ckpt.run_id) {
            let payload = serde_json::json!({
                "state": "checkpoint_deleted",
                "branch": ckpt.branch,
                "repo": ckpt.repo_url,
                "pr_url": target.pr_url,
            });
            let _ = sqlx::query(
                "INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'lifecycle', $2)",
            )
            .bind(event_run_id)
            .bind(payload)
            .execute(pool)
            .await;
        }
        deleted.push(ckpt.branch.clone());
    }
    (deleted, errors)
}

/// Cleans up open checkpoints for `req`'s chat repository once `req` has shipped a PR.
pub async fn cleanup_chat_checkpoints(
    gh: &GitHub,
    pool: &PgPool,
    req: &PushRequest,
) -> Result<(Vec<String>, Vec<String>), PushReqError> {
    let (Some(pr_url), Some(head_sha)) = (
        req.pr_url.as_deref().filter(|s| !s.is_empty()),
        req.head_sha.as_deref().filter(|s| !s.is_empty()),
    ) else {
        return Ok((Vec::new(), Vec::new()));
    };
    if req.state != "pushed" {
        return Ok((Vec::new(), Vec::new()));
    }
    cleanup_chat_checkpoints_at_pr(
        gh,
        pool,
        req.chat_id,
        &req.repo_url,
        pr_url,
        &req.branch,
        head_sha,
        req.run_id,
        false,
    )
    .await
}

/// Cleans up open checkpoints for a chat repository against a known PR URL,
/// branch, and head SHA.
#[allow(clippy::too_many_arguments)]
pub async fn cleanup_chat_checkpoints_at_pr(
    gh: &GitHub,
    pool: &PgPool,
    chat_id: Uuid,
    repo_url: &str,
    pr_url: &str,
    pr_branch: &str,
    pr_head_sha: &str,
    run_id: Option<Uuid>,
    skip_checked: bool,
) -> Result<(Vec<String>, Vec<String>), PushReqError> {
    if pr_url.is_empty() || pr_head_sha.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let ckpts: Vec<RunCheckpoint> = sqlx::query_as(
        r#"
        SELECT * FROM run_checkpoints
        WHERE chat_id = $1 AND repo_url = $2 AND deleted_at IS NULL
        ORDER BY created_at, id
        "#,
    )
    .bind(chat_id)
    .bind(repo_url)
    .fetch_all(pool)
    .await?;
    if ckpts.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let Some((owner, name)) = parse_repo(repo_url) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let cr: Option<ChatCodeReview> =
        sqlx::query_as("SELECT * FROM chat_code_reviews WHERE chat_id = $1 AND repo_url = $2")
            .bind(chat_id)
            .bind(repo_url)
            .fetch_optional(pool)
            .await?;
    let clean_head = cr.is_some_and(|c| !c.dirty && c.head_sha.as_deref() == Some(pr_head_sha));

    let target = CheckpointTarget {
        owner,
        name,
        repo_url: repo_url.to_owned(),
        pr_url: pr_url.to_owned(),
        pr_branch: pr_branch.to_owned(),
        pr_head_sha: pr_head_sha.to_owned(),
        run_id,
        clean_head,
        is_ticket: false,
        skip_already_checked: skip_checked,
    };
    Ok(cleanup_checkpoints(gh, pool, &target, &ckpts).await)
}

/// Reports whether `commit_sha` (with optional `tree_sha`) is already contained
/// in `pr_head_sha`.
pub async fn commit_contained_in_pr(
    gh: &GitHub,
    owner: &str,
    name: &str,
    pr_head_sha: &str,
    commit_sha: &str,
    tree_sha: &str,
) -> Result<bool, PushReqError> {
    let target = CheckpointTarget {
        owner: owner.to_owned(),
        name: name.to_owned(),
        pr_head_sha: pr_head_sha.to_owned(),
        ..Default::default()
    };
    let ckpt = RunCheckpoint {
        id: Uuid::nil(),
        workspace_id: Uuid::nil(),
        run_id: None,
        chat_id: None,
        repo_url: String::new(),
        branch: String::new(),
        commit_sha: (!commit_sha.is_empty()).then(|| commit_sha.to_owned()),
        tree_sha: (!tree_sha.is_empty()).then(|| tree_sha.to_owned()),
        source_branch: String::new(),
        has_uncommitted: false,
        recovered_by_run_id: None,
        last_checked_pr_sha: None,
        created_at: chrono::Utc::now(),
        deleted_at: None,
    };
    checkpoint_contained(gh, &target, &ckpt, commit_sha, false).await
}
