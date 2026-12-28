//! Push request shipping and database recording.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::models::PushRequest;

use super::github::{GATE_STATUS_CONTEXT, GitHub, PushReqError, parse_repo};
use super::refs::CHECKPOINT_REF_PREFIX;

/// Names the refs the runner stages reviewed commits on.
pub const STAGING_PREFIX: &str = "refs/vesper/checkpoints/push/";

/// Returns the staging ref where request `id`'s commit waits for the person.
pub fn staging_branch(id: Uuid) -> String {
    let _ = CHECKPOINT_REF_PREFIX;
    format!("{STAGING_PREFIX}{id}")
}

/// One commit a request ships, as the card lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
}

/// What shipping did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShipResult {
    pub pr_number: i32,
    pub pr_url: String,
    pub pr_state: String,
    pub opened: bool,
    pub promoted: bool,
}

fn refuse(err: PushReqError) -> PushReqError {
    match err {
        PushReqError::Api {
            status: 401,
            message,
        } => PushReqError::Refusal(format!(
            "GitHub rejected the token in Settings → Connections & secrets (git:pat): {message}"
        )),
        PushReqError::Api {
            status: 403,
            message,
        } => PushReqError::Refusal(format!(
            "The GitHub token can't push to this repository: {message}"
        )),
        PushReqError::Api {
            status: 422,
            message,
        } => PushReqError::Refusal(format!("GitHub refused: {message}")),
        PushReqError::NotFound => PushReqError::Refusal(
            "GitHub can't find the repository with this token (it may lack access).".to_owned(),
        ),
        other => other,
    }
}

async fn push_branch_ref(
    gh: &GitHub,
    owner: &str,
    name: &str,
    branch: &str,
    sha: &str,
) -> Result<(), PushReqError> {
    let current = gh.branch_sha(owner, name, branch).await.map_err(refuse)?;
    if current.is_empty() {
        gh.create_branch(owner, name, branch, sha)
            .await
            .map_err(refuse)?;
    } else if current != sha
        && let Err(err) = gh.fast_forward(owner, name, branch, sha).await
    {
        if matches!(err, PushReqError::Api { status: 422, .. }) {
            return Err(PushReqError::Refusal(format!(
                "{branch} moved on GitHub since this was staged, and Vesper never force-pushes. Ask the persona to build on the branch's latest commit and request the push again."
            )));
        }
        return Err(refuse(err));
    }
    Ok(())
}

/// Points `branch` at `head_sha` (fast-forward only) and opens a draft PR into
/// `base` if none is open yet.
#[allow(clippy::too_many_arguments)]
pub async fn ensure_draft_pr(
    gh: &GitHub,
    repo_url: &str,
    branch: &str,
    base: &str,
    head_sha: &str,
    title: &str,
    body: &str,
) -> Result<ShipResult, PushReqError> {
    let Some((owner, name)) = parse_repo(repo_url) else {
        return Err(PushReqError::Refusal(
            "Vesper only pushes to github.com repositories.".to_owned(),
        ));
    };
    if branch.trim().is_empty() || base.trim().is_empty() || head_sha.trim().is_empty() {
        return Err(PushReqError::Refusal(
            "Missing branch, base, or commit SHA for draft backup.".to_owned(),
        ));
    }
    push_branch_ref(gh, &owner, &name, branch, head_sha).await?;

    let mut out = ShipResult::default();
    let existing = gh
        .open_pull_request(&owner, &name, branch)
        .await
        .map_err(refuse)?;
    let trimmed_title = title.trim();
    let pr = match existing {
        None => {
            let t = if trimmed_title.is_empty() {
                branch
            } else {
                trimmed_title
            };
            let created = gh
                .create_pull_request(&owner, &name, branch, base, t, body, true)
                .await
                .map_err(refuse)?;
            out.opened = true;
            created
        }
        Some(mut pr) => {
            if pr.draft
                && !trimmed_title.is_empty()
                && (trimmed_title != pr.title || (!body.is_empty() && body != pr.body))
                && let Some(updated) = gh
                    .update_pull_request(&owner, &name, pr.number, trimmed_title, body)
                    .await
                    .map_err(refuse)?
            {
                pr = updated;
            }
            pr
        }
    };
    out.pr_number = pr.number;
    out.pr_url = pr.html_url;
    out.pr_state = if pr.draft || out.opened {
        "draft".to_owned()
    } else {
        "open".to_owned()
    };
    Ok(out)
}

#[derive(Debug, Clone, Copy, Default)]
struct GateReportSummary<'a> {
    present: bool,
    status: &'a str,
    gates_skipped: bool,
    skip_reason: Option<&'a str>,
    config_modified: bool,
    workflows_modified: bool,
    verdict: &'a str,
}

impl<'a> GateReportSummary<'a> {
    fn from_request(r: &'a PushRequest) -> Self {
        let Some(rep) = r
            .gate_report
            .as_ref()
            .and_then(serde_json::Value::as_object)
        else {
            return Self::default();
        };
        Self {
            present: true,
            status: rep.get("status").and_then(|v| v.as_str()).unwrap_or(""),
            gates_skipped: rep
                .get("gates_skipped")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            skip_reason: rep
                .get("skip_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty()),
            config_modified: rep
                .get("config_modified")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            workflows_modified: rep
                .get("workflows_modified")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            verdict: rep.get("verdict").and_then(|v| v.as_str()).unwrap_or(""),
        }
    }
}

/// Points the request's branch at its reviewed commit and opens its PR (or
/// marks an existing draft PR ready for review when `r.draft` is false).
pub async fn ship(gh: &GitHub, r: &PushRequest) -> Result<ShipResult, PushReqError> {
    ship_with_blobs(gh, None, r).await
}

/// Like [`ship`], uploading any staged Git LFS objects from `blobs`
/// (`lfs-staging` bucket) to GitHub's LFS Batch API right before promoting the
/// git branch ref, and deleting the staged LFS blobs once shipped.
pub async fn ship_with_blobs(
    gh: &GitHub,
    blobs: Option<&vesper_core::blob::Store>,
    r: &PushRequest,
) -> Result<ShipResult, PushReqError> {
    let Some((owner, name)) = parse_repo(&r.repo_url) else {
        return Err(PushReqError::Refusal(
            "Vesper only pushes to github.com repositories.".to_owned(),
        ));
    };
    let (Some(sha), Some(base)) = (
        r.head_sha.as_deref().filter(|s| !s.is_empty()),
        r.base_branch.as_deref().filter(|s| !s.is_empty()),
    ) else {
        return Err(PushReqError::Refusal(
            "This request was never staged, so there is nothing to push.".to_owned(),
        ));
    };

    let human_approved = !r.auto || r.decided_at.is_some();
    let gate = GateReportSummary::from_request(r);
    if gate.present {
        if !human_approved && !r.draft {
            if gate.gates_skipped {
                return Err(PushReqError::Refusal(
                    "Automatic push refused because PR quality gates were skipped; approve the push request manually."
                        .to_owned(),
                ));
            }
            if gate.config_modified || gate.workflows_modified {
                return Err(PushReqError::Refusal(
                    "Automatic push refused because PR quality gate configuration or CI workflows were modified; approve the push request manually."
                        .to_owned(),
                ));
            }
            if gate.verdict == "inconclusive" {
                return Err(PushReqError::Refusal(
                    "Automatic push refused because PR quality gates were inconclusive; re-run gates or approve the push request manually."
                        .to_owned(),
                ));
            }
            if !gate.status.is_empty() && gate.status != "passed" && gate.status != "skipped" {
                return Err(PushReqError::Refusal(format!(
                    "Automatic push refused because PR quality gates did not pass (status: {}); fix failing checks or approve the push request manually.",
                    gate.status
                )));
            }
        }
        if gate.status == "running" && !gate.gates_skipped && r.decided_at.is_none() {
            return Err(PushReqError::Refusal(
                "PR quality gates are still running (unfinished gate report); wait for gates to finish or explicitly approve the push request."
                    .to_owned(),
            ));
        }
    }

    // Even a human approval must not ship a branch that is behind its base: the
    // base can move between staging and approval (e.g. two migrations with the
    // same number). Drafts and explicitly skipped gates are exempt; a failed
    // compare does not block.
    if !r.draft && !gate.gates_skipped {
        match gh.compare(&owner, &name, base, sha).await {
            Ok(cmp) if cmp.behind_by > 0 => {
                let n = cmp.behind_by;
                return Err(PushReqError::Refusal(format!(
                    "This branch is {n} commit{} behind {base}. Merge {base} into the branch, re-run the PR gates, and request the push again.",
                    if n == 1 { "" } else { "s" }
                )));
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, base, "base comparison failed; shipping anyway"),
        }
    }

    let staged_lfs = vesper_core::lfs::parse_staged_lfs_objects(&r.lfs_objects);
    if !staged_lfs.is_empty() {
        let Some(blobs) = blobs else {
            return Err(PushReqError::Refusal(
                "This push carries staged Git LFS objects, but blob storage is unavailable on the server."
                    .to_owned(),
            ));
        };
        super::lfs::upload_staged_lfs_objects(gh, blobs, &r.repo_url, &staged_lfs)
            .await
            .map_err(refuse)?;
    }

    push_branch_ref(gh, &owner, &name, &r.branch, sha).await?;

    let mut out = ShipResult::default();
    let existing = gh
        .open_pull_request(&owner, &name, &r.branch)
        .await
        .map_err(refuse)?;
    let trimmed_title = r.title.trim();
    let pr = match existing {
        None => {
            let t = if trimmed_title.is_empty() {
                r.branch.as_str()
            } else {
                trimmed_title
            };
            let created = gh
                .create_pull_request(&owner, &name, &r.branch, base, t, &r.body, r.draft)
                .await
                .map_err(refuse)?;
            out.opened = true;
            created
        }
        Some(mut pr) => {
            if pr.draft && !r.draft {
                if !trimmed_title.is_empty()
                    && (trimmed_title != pr.title || (!r.body.is_empty() && r.body != pr.body))
                    && let Some(mut updated) = gh
                        .update_pull_request(&owner, &name, pr.number, trimmed_title, &r.body)
                        .await
                        .map_err(refuse)?
                {
                    if updated.node_id.is_empty() {
                        updated.node_id = pr.node_id;
                    }
                    pr = updated;
                }
                gh.mark_pull_request_ready_for_review(&pr.node_id)
                    .await
                    .map_err(refuse)?;
                pr.draft = false;
                out.promoted = true;
            }
            pr
        }
    };
    out.pr_number = pr.number;
    out.pr_url = pr.html_url;
    out.pr_state = if pr.draft || (out.opened && r.draft) {
        "draft".to_owned()
    } else {
        "open".to_owned()
    };
    if gate.present {
        let (state, description) = if (gate.status == "passed"
            || (gate.status == "skipped" && !gate.gates_skipped))
            && gate.verdict != "inconclusive"
        {
            ("success", "PR quality gates passed".to_owned())
        } else if gate.gates_skipped {
            let reason = gate.skip_reason.unwrap_or("requested by user");
            ("success", format!("overridden (gates skipped): {reason}"))
        } else if human_approved {
            let kind = if gate.verdict == "inconclusive" {
                "infra bypass"
            } else {
                "overridden"
            };
            ("success", format!("{kind}: approved by user"))
        } else {
            ("failure", "PR quality gates failed".to_owned())
        };
        if let Err(err) = gh
            .create_commit_status(
                &owner,
                &name,
                sha,
                GATE_STATUS_CONTEXT,
                state,
                &description,
                Some(&out.pr_url),
            )
            .await
        {
            tracing::debug!(
                ?err,
                "post vesper/gates commit status skipped (token may lack statuses:write)"
            );
        }
    }
    if let Some(staging) = r.staging_ref.as_deref().filter(|s| !s.is_empty()) {
        gh.delete_checkpoint(&owner, &name, staging).await;
    }
    if let Some(blobs) = blobs
        && !staged_lfs.is_empty()
    {
        super::lfs::cleanup_staged_lfs_objects(blobs, &staged_lfs).await;
    }
    Ok(out)
}

/// Drops a declined or replaced request's staging ref, best effort.
pub async fn discard(gh: &GitHub, r: &PushRequest) {
    discard_with_blobs(gh, None, r).await;
}

/// Like [`discard`], also deleting any staged Git LFS blobs held in `blobs`
/// (`lfs-staging` bucket) so rejected pushes never leak local storage.
pub async fn discard_with_blobs(
    gh: &GitHub,
    blobs: Option<&vesper_core::blob::Store>,
    r: &PushRequest,
) {
    if let Some(blobs) = blobs {
        let staged_lfs = vesper_core::lfs::parse_staged_lfs_objects(&r.lfs_objects);
        if !staged_lfs.is_empty() {
            super::lfs::cleanup_staged_lfs_objects(blobs, &staged_lfs).await;
        }
    }
    let Some((owner, name)) = parse_repo(&r.repo_url) else {
        return;
    };
    let Some(staging) = r.staging_ref.as_deref().filter(|s| !s.is_empty()) else {
        return;
    };
    gh.delete_checkpoint(&owner, &name, staging).await;
}

/// Records how shipping a claimed request went in Postgres.
pub async fn finish(
    pool: &PgPool,
    r: &PushRequest,
    res: Result<&ShipResult, &PushReqError>,
) -> Result<PushRequest, PushReqError> {
    match res {
        Err(ship_err) => {
            let msg = match ship_err {
                PushReqError::Refusal(reason) => reason.clone(),
                other => format!("Pushing failed: {other}"),
            };
            let updated: PushRequest = sqlx::query_as(
                r#"
                UPDATE push_requests
                SET state = 'failed', error = $2, pr_url = NULL, pr_number = NULL,
                    pr_state = NULL, decided_at = coalesce(decided_at, now())
                WHERE id = $1
                RETURNING *
                "#,
            )
            .bind(r.id)
            .bind(&msg)
            .fetch_one(pool)
            .await?;
            Ok(updated)
        }
        Ok(ship_res) => {
            let pr_state = if ship_res.pr_state.is_empty() {
                if r.draft { "draft" } else { "open" }
            } else {
                ship_res.pr_state.as_str()
            };
            let updated: PushRequest = sqlx::query_as(
                r#"
                UPDATE push_requests
                SET state = 'pushed', error = NULL, pr_url = $2, pr_number = $3,
                    pr_state = $4, decided_at = coalesce(decided_at, now())
                WHERE id = $1
                RETURNING *
                "#,
            )
            .bind(r.id)
            .bind(&ship_res.pr_url)
            .bind(ship_res.pr_number)
            .bind(pr_state)
            .fetch_one(pool)
            .await?;

            sqlx::query(
                r#"
                UPDATE chat_repositories
                SET work_branches = array_append(work_branches, $3::text)
                WHERE chat_id = $1 AND repo_url = $2 AND NOT ($3::text = ANY(work_branches))
                "#,
            )
            .bind(r.chat_id)
            .bind(&r.repo_url)
            .bind(&r.branch)
            .execute(pool)
            .await?;

            Ok(updated)
        }
    }
}

/// The error a push interrupted by a server restart is left with.
pub const INTERRUPTED_ERROR: &str = "Interrupted by server restart; request the push again.";

/// Fails requests a crashed or restarted server left in `pushing`: shipping
/// runs inside the request that claimed it, so nothing else will finish
/// them. Only requests claimed over five minutes ago are touched (a ship is
/// at most a handful of GitHub calls with 30s timeouts each), so a push
/// another live process is shipping right now is left alone. Should one
/// still be caught, its `finish` overwrites this with the real outcome.
/// Returns how many were failed.
pub async fn fail_interrupted(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE push_requests SET state = 'failed', error = $1 \
         WHERE state = 'pushing' AND decided_at < now() - interval '5 minutes'",
    )
    .bind(INTERRUPTED_ERROR)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
