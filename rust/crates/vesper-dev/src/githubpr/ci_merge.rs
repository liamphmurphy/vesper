//! CI status rollup and PR merging, ported from
//! `server/internal/githubpr/ci_merge.go`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

use super::review_requests::{GitHubPrError, Service, path_escape};
use super::workbench::PRCheckRun;

/// Legacy commit status on the PR head commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRCommitStatus {
    pub context: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

pub const CI_STATE_PASSING: &str = "passing";
pub const CI_STATE_FAILING: &str = "failing";
pub const CI_STATE_PENDING: &str = "pending";
pub const CI_STATE_NONE: &str = "none";

pub const MERGE_METHOD_MERGE: &str = "merge";
pub const MERGE_METHOD_SQUASH: &str = "squash";
pub const MERGE_METHOD_REBASE: &str = "rebase";

/// Rolls the head commit's check runs and commit statuses up into one state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRCISummary {
    pub state: String,
    pub total: usize,
    pub passing: usize,
    pub failing: usize,
    pub pending: usize,
    pub skipped: usize,
}

/// Rolls check runs and commit statuses up the way GitHub's status check
/// rollup does.
pub fn summarize_ci(check_runs: &[PRCheckRun], statuses: &[PRCommitStatus]) -> PRCISummary {
    let mut sum = PRCISummary::default();
    for cr in check_runs {
        sum.total += 1;
        if !cr.status.trim().eq_ignore_ascii_case("completed") {
            sum.pending += 1;
            continue;
        }
        match cr.conclusion.trim().to_lowercase().as_str() {
            "success" => sum.passing += 1,
            "skipped" | "neutral" | "stale" => sum.skipped += 1,
            "failure" | "timed_out" | "action_required" | "startup_failure" | "cancelled" => {
                sum.failing += 1;
            }
            _ => sum.pending += 1,
        }
    }
    for st in statuses {
        sum.total += 1;
        match st.state.trim().to_lowercase().as_str() {
            "success" => sum.passing += 1,
            "failure" | "error" => sum.failing += 1,
            _ => sum.pending += 1,
        }
    }
    sum.state = if sum.failing > 0 {
        CI_STATE_FAILING.to_owned()
    } else if sum.pending > 0 {
        CI_STATE_PENDING.to_owned()
    } else if sum.total > 0 {
        CI_STATE_PASSING.to_owned()
    } else {
        CI_STATE_NONE.to_owned()
    };
    sum
}

pub(crate) struct RepoMergeSettings {
    pub methods: Vec<String>,
    pub can_merge: Option<bool>,
}

/// Payload for [`Service::merge_pr`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeInput {
    pub method: String,
    pub expected_head_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit_message: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_non_green: bool,
}

/// GitHub's answer to a merge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeResult {
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub method: String,
}

impl Service {
    pub(crate) async fn fetch_commit_statuses(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        sha: &str,
    ) -> Result<Vec<PRCommitStatus>, GitHubPrError> {
        let path = format!(
            "/repos/{}/{}/commits/{}/status?per_page=100",
            path_escape(owner),
            path_escape(repo),
            path_escape(sha)
        );
        let (_, raw) = self
            .rest_request(reqwest::Method::GET, &path, token, None)
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct Parsed {
            #[serde(default)]
            statuses: Vec<PRCommitStatus>,
        }
        let parsed: Parsed = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode commit statuses: {e}")))?;
        Ok(parsed.statuses)
    }

    pub(crate) async fn fetch_repo_merge_settings(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
    ) -> Result<RepoMergeSettings, GitHubPrError> {
        let path = format!("/repos/{}/{}", path_escape(owner), path_escape(repo));
        let (_, raw) = self
            .rest_request(reqwest::Method::GET, &path, token, None)
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct Perms {
            #[serde(default)]
            push: bool,
            #[serde(default)]
            maintain: bool,
            #[serde(default)]
            admin: bool,
        }
        #[derive(Deserialize)]
        struct Parsed {
            allow_merge_commit: Option<bool>,
            allow_squash_merge: Option<bool>,
            allow_rebase_merge: Option<bool>,
            permissions: Option<Perms>,
        }
        let parsed: Parsed = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode repository: {e}")))?;
        let mut methods = Vec::new();
        if parsed.allow_squash_merge.unwrap_or(true) {
            methods.push(MERGE_METHOD_SQUASH.to_owned());
        }
        if parsed.allow_merge_commit.unwrap_or(true) {
            methods.push(MERGE_METHOD_MERGE.to_owned());
        }
        if parsed.allow_rebase_merge.unwrap_or(true) {
            methods.push(MERGE_METHOD_REBASE.to_owned());
        }
        let can_merge = parsed.permissions.map(|p| p.push || p.maintain || p.admin);
        Ok(RepoMergeSettings { methods, can_merge })
    }

    /// Merges a pull request on GitHub at the head commit the caller expects.
    pub async fn merge_pr(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        number: i32,
        input: MergeInput,
    ) -> Result<MergeResult, GitHubPrError> {
        let method = input.method.trim().to_lowercase();
        if !matches!(
            method.as_str(),
            MERGE_METHOD_MERGE | MERGE_METHOD_SQUASH | MERGE_METHOD_REBASE
        ) {
            return Err(GitHubPrError::App(AppError::invalid(
                "method",
                "must be merge, squash or rebase",
            )));
        }
        let sha = input.expected_head_sha.trim();
        if sha.is_empty() {
            return Err(GitHubPrError::App(AppError::invalid(
                "expected_head_sha",
                "is required: the head commit you reviewed",
            )));
        }
        if !input.allow_non_green {
            let (esc_owner, esc_repo) = (path_escape(owner), path_escape(repo));
            let (checks_res, statuses_res) = tokio::join!(
                self.fetch_check_runs(token, &esc_owner, &esc_repo, sha),
                self.fetch_commit_statuses(token, owner, repo, sha),
            );
            let checks = checks_res.unwrap_or_default();
            let statuses = statuses_res.unwrap_or_default();
            let summary = summarize_ci(&checks, &statuses);
            if summary.state == CI_STATE_FAILING {
                return Err(GitHubPrError::App(AppError::conflict(format!(
                    "cannot merge while CI or vesper/gates is failing ({} failing of {} checks); pass allow_non_green to override",
                    summary.failing, summary.total
                ))));
            }
            if summary.state == CI_STATE_PENDING {
                return Err(GitHubPrError::App(AppError::conflict(format!(
                    "cannot merge while CI or vesper/gates is still pending ({} pending of {} checks); wait for checks or pass allow_non_green to override",
                    summary.pending, summary.total
                ))));
            }
        }
        let mut payload = serde_json::Map::new();
        payload.insert(
            "merge_method".to_owned(),
            serde_json::Value::String(method.clone()),
        );
        payload.insert("sha".to_owned(), serde_json::Value::String(sha.to_owned()));
        if !input.commit_title.trim().is_empty() {
            payload.insert(
                "commit_title".to_owned(),
                serde_json::Value::String(input.commit_title.trim().to_owned()),
            );
        }
        if !input.commit_message.trim().is_empty() {
            payload.insert(
                "commit_message".to_owned(),
                serde_json::Value::String(input.commit_message.trim().to_owned()),
            );
        }
        let path = format!(
            "/repos/{}/{}/pulls/{number}/merge",
            path_escape(owner),
            path_escape(repo)
        );
        let (_, raw) = match self
            .rest_request(
                reqwest::Method::PUT,
                &path,
                token,
                Some(&serde_json::Value::Object(payload)),
            )
            .await
        {
            Ok(v) => v,
            Err((status, err)) => {
                if matches!(status, 405 | 409 | 422) {
                    return Err(GitHubPrError::App(AppError::conflict(err.to_string())));
                }
                return Err(err);
            }
        };
        let mut out: MergeResult = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode merge result: {e}")))?;
        out.method = method;
        Ok(out)
    }
}
