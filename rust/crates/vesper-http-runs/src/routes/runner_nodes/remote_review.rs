//! Process runners supply evidence, not an approval or a gate verdict.
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_proto::codechanges::{CodeChange, apply_code_change_budget};
use vesper_runner::{
    engine::{
        code_review::{is_commit, parse_commit_list},
        pr_gates::code_changes_to_diff_files,
    },
    prgates::{
        config,
        eval::{self, Report},
    },
    store::code_review::{SetPushRequestStagedParams, set_push_request_staged},
};

const INCOMPLETE: &str = "Incomplete push review. Update the runner and request a new push.";

#[derive(serde::Deserialize)]
struct Review {
    base_branch: String,
    base_sha: String,
    commits: String,
    config: String,
    files: Vec<CodeChange>,
}

fn finish_report(
    review: &Review,
    head: &str,
    initial: Option<Value>,
    policy: Option<&vesper_runner::store::models::RepositoryPushPolicy>,
) -> Result<Report, &'static str> {
    if !is_commit(head)
        || !is_commit(&review.base_sha)
        || review.base_branch.trim().is_empty()
        || review.files.is_empty()
        || review.files.iter().any(|f| {
            f.truncated
                || f.path.is_empty()
                || (!f.binary && f.additions > 0 && f.patch.as_deref().is_none_or(str::is_empty))
        })
    {
        return Err(INCOMPLETE);
    }
    let mut report: Report = initial
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| INCOMPLETE)?
        .unwrap_or_default();
    let internal = policy
        .map(|p| config::parse_repo_config_json(&p.gate_config))
        .unwrap_or_default();
    let storage = policy
        .map(|p| config::normalize_gate_storage(&p.gate_storage))
        .unwrap_or_default();
    let checked_in = if storage == config::STORAGE_INTERNAL {
        config::RepoConfig::default()
    } else {
        config::parse_yaml(review.config.as_bytes())
            .map_err(|_| "Invalid gate configuration on the base branch. Repair it and retry.")?
    };
    let resolved = config::resolve(&internal, &checked_in, &Default::default(), "");
    report.config_source = resolved.primary_source;
    let cfg = resolved.config;
    let files = code_changes_to_diff_files(&review.files);
    let scan = eval::check_secrets_and_patterns(&cfg, &files);
    if scan.status != eval::STATUS_PASSED {
        return Err(
            "Secret or forbidden pattern found. Review the staged changes and request a new push.",
        );
    }
    let paths = review
        .files
        .iter()
        .flat_map(|f| std::iter::once(&f.path).chain(f.old_path.iter()))
        .collect::<Vec<_>>();
    report.head_sha = head.into();
    report.config_modified = eval::diff_modifies_gates_config(&paths);
    report.workflows_modified = eval::diff_modifies_workflows(&paths);
    report.set_check(scan);
    if let Some(check) = config::check_gate_storage_policy(storage, &files) {
        report.set_check(check);
    }
    if report.checks.iter().any(|c| {
        c.id == vesper_runner::prgates::GATE_TEST_PAIRED && c.status == eval::STATUS_PENDING
    }) {
        report.set_check(eval::check_test_paired(&cfg, &files));
    }
    // This job does not execute arbitrary repository commands. An unfinished
    // check needs explicit human review and must never be counted as a pass.
    for check in &mut report.checks {
        if matches!(
            check.status.as_str(),
            eval::STATUS_PENDING | eval::STATUS_RUNNING | ""
        ) {
            check.status = eval::STATUS_FAILED.into();
            check.outcome = eval::OUTCOME_ERROR.into();
            check.summary =
                "This check was unavailable during remote staging. Verify it in CI.".into();
        }
    }
    report.recount(true);
    report.block_auto_push = true;
    report.require_override = report.status == eval::STATUS_FAILED;
    Ok(report)
}

pub(super) async fn settle(
    pool: &PgPool,
    workspace: Uuid,
    id: Uuid,
    result: &Value,
) -> Result<(), &'static str> {
    let row = sqlx::query_as::<_, vesper_runner::store::models::PushRequest>(
        "SELECT * FROM push_requests WHERE id=$1 AND workspace_id=$2 AND state='staging'",
    )
    .bind(id)
    .bind(workspace)
    .fetch_optional(pool)
    .await
    .map_err(|_| "Could not load the push request.")?;
    let Some(request) = row else { return Ok(()) };
    let staging = request.staging_ref;
    if result["branch"] != request.branch || staging.as_deref().is_none_or(str::is_empty) {
        return Err(INCOMPLETE);
    }
    let policy = vesper_runner::store::code_review::get_repository_push_policy(
        pool,
        request.user_id,
        &request.repo_url,
    )
    .await
    .map_err(|_| "Could not load the repository gate settings.")?;
    let head = result["head_sha"].as_str().ok_or(INCOMPLETE)?;
    let review: Review =
        serde_json::from_value(result["review"].clone()).map_err(|_| INCOMPLETE)?;
    let commits = parse_commit_list(review.commits.as_bytes());
    if commits.first().is_none_or(|c| c.sha != head) {
        return Err(INCOMPLETE);
    }
    let report = finish_report(&review, head, request.gate_report, policy.as_ref())?;
    set_push_request_staged(
        pool,
        &SetPushRequestStagedParams {
            id,
            base_branch: Some(&review.base_branch),
            base_sha: Some(&review.base_sha),
            head_sha: Some(head),
            staging_ref: staging.as_deref(),
            commits: serde_json::to_value(commits).map_err(|_| INCOMPLETE)?,
            files: serde_json::to_value(apply_code_change_budget(review.files))
                .map_err(|_| INCOMPLETE)?,
            gate_report: Some(serde_json::to_value(report).map_err(|_| INCOMPLETE)?),
            lfs_objects: None,
        },
    )
    .await
    .map_err(|_| "Could not save the staged review.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remote_review_completes_skips_and_rejects_incomplete_or_forbidden_changes() {
        let mut review = Review {
            base_branch: "main".into(),
            base_sha: "a".repeat(40),
            commits: String::new(),
            config: String::new(),
            files: vec![CodeChange {
                path: "src/app.rs".into(),
                additions: 1,
                patch: Some("@@ -0,0 +1 @@\n+hello\n".into()),
                ..Default::default()
            }],
        };
        let head = "b".repeat(40);
        let initial = json!({"gates_skipped":true,"status":"running","checks":[{"id":"no_secrets_and_patterns","status":"pending"},{"id":"tests","status":"skipped"}]});
        let report = finish_report(&review, &head, Some(initial.clone()), None).unwrap();
        assert_eq!(report.status, "skipped");
        assert_eq!(report.passed_count, 1);
        assert_eq!(report.head_sha, head);
        assert!(report.block_auto_push);
        let unrun = finish_report(
            &review,
            &head,
            Some(json!({"checks":[{"id":"tests","status":"pending"}]})),
            None,
        )
        .unwrap();
        assert_eq!(unrun.verdict, "inconclusive");
        assert!(unrun.require_override);
        review.files[0].truncated = true;
        assert!(finish_report(&review, &head, None, None).is_err());
        review.files[0].truncated = false;
        review.files[0].patch = Some("@@ -0,0 +1 @@\n+hello\u{202e}world\n".into());
        assert!(finish_report(&review, &head, Some(initial), None).is_err());
    }
}
