//! GitHub REST/GraphQL client for shipping push requests and cleaning up
//! checkpoints, ported from `server/internal/pushreq/github.go`.

use std::sync::LazyLock;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::refs::checkpoint_refs;

/// Matches Go's `url.PathEscape` (leaves `-`, `_`, `.`, `~` unescaped).
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// GitHub's REST API base URL.
pub const DEFAULT_BASE_URL: &str = "https://api.github.com";

/// Commit status context Vesper posts for PR quality gate verdicts.
pub const GATE_STATUS_CONTEXT: &str = "vesper/gates";

static REPO_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$",
    )
    .ok()
});

static PR_URL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/pull/(\d+)(?:[/?#].*)?$")
        .ok()
});

/// Errors returned by [`GitHub`] and shipping operations.
#[derive(Debug, thiserror::Error)]
pub enum PushReqError {
    #[error("pushreq: not found on GitHub")]
    NotFound,
    #[error("GitHub answered {status}: {message}")]
    Api { status: u16, message: String },
    #[error("{0}")]
    Refusal(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// Reads owner and name from a `github.com` repository URL (HTTPS or SSH).
pub fn parse_repo(repo_url: &str) -> Option<(String, String)> {
    let re = REPO_RE.as_ref()?;
    let caps = re.captures(repo_url.trim())?;
    Some((
        caps.get(1)?.as_str().to_owned(),
        caps.get(2)?.as_str().to_owned(),
    ))
}

/// Returns the HTTPS form of a `github.com` repository URL.
pub fn https_url(repo_url: &str) -> Option<String> {
    let (owner, name) = parse_repo(repo_url)?;
    Some(format!("https://github.com/{owner}/{name}.git"))
}

/// Extracts owner, repo name, and pull request number from a GitHub PR URL.
pub fn parse_pr_url(raw: &str) -> Option<(String, String, i32)> {
    let re = PR_URL_RE.as_ref()?;
    let caps = re.captures(raw.trim())?;
    let num: i32 = caps.get(3)?.as_str().parse().ok()?;
    if num <= 0 {
        return None;
    }
    Some((
        caps.get(1)?.as_str().to_owned(),
        caps.get(2)?.as_str().to_owned(),
        num,
    ))
}

fn path_escape(s: &str) -> String {
    utf8_percent_encode(s, PATH_SEGMENT).to_string()
}

fn escape_branch(branch: &str) -> String {
    branch
        .split('/')
        .map(path_escape)
        .collect::<Vec<_>>()
        .join("/")
}

fn git_ref_path(owner: &str, name: &str, endpoint: &str, git_ref: &str) -> String {
    let trimmed = git_ref.strip_prefix("refs/").unwrap_or(git_ref);
    format!(
        "/repos/{}/{}/git/{endpoint}/{}",
        path_escape(owner),
        path_escape(name),
        escape_branch(trimmed)
    )
}

/// Pull request subset used by shipping and checkpoint cleanup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PullRequest {
    #[serde(default)]
    pub number: i32,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub head: PrRef,
    #[serde(default)]
    pub base: PrRef,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrRef {
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub r#ref: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompareTree {
    #[serde(default)]
    pub sha: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompareCommitInner {
    #[serde(default)]
    pub tree: CompareTree,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompareCommit {
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub commit: CompareCommitInner,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompareFile {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub previous_filename: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub sha: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompareResult {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub ahead_by: i32,
    #[serde(default)]
    pub behind_by: i32,
    #[serde(default)]
    pub base_commit: CompareCommit,
    #[serde(default)]
    pub merge_base_commit: CompareCommit,
    #[serde(default)]
    pub commits: Vec<CompareCommit>,
    #[serde(default)]
    pub files: Vec<CompareFile>,
}

/// The slice of the GitHub REST/GraphQL API shipping needs.
#[derive(Debug, Clone)]
pub struct GitHub {
    pub base_url: String,
    pub client: reqwest::Client,
    pub token: String,
}

impl GitHub {
    pub fn new(token: impl Into<String>) -> Self {
        Self::with_base_url(DEFAULT_BASE_URL, token)
    }

    pub fn with_base_url(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base_url: base_url.into(),
            client,
            token: token.into(),
        }
    }

    async fn request_json<B: Serialize, T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<Option<T>, PushReqError> {
        let base = if self.base_url.is_empty() {
            DEFAULT_BASE_URL
        } else {
            self.base_url.as_str()
        };
        let url = format!("{}{path}", base.trim_end_matches('/'));
        let mut req = self
            .client
            .request(method, &url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("Authorization", format!("Bearer {}", self.token))
            .header("User-Agent", "vesper");
        if let Some(b) = body {
            req = req.json(b);
        }
        let res = req.send().await?;
        let status = res.status().as_u16();
        let raw = res.bytes().await?;
        if status == 404 {
            return Err(PushReqError::NotFound);
        }
        if status >= 300 {
            #[derive(Deserialize)]
            struct ErrItem {
                #[serde(default)]
                message: String,
            }
            #[derive(Deserialize)]
            struct ErrBody {
                #[serde(default)]
                message: String,
                #[serde(default)]
                errors: Vec<ErrItem>,
            }
            let mut msg = String::new();
            if let Ok(parsed) = serde_json::from_slice::<ErrBody>(&raw) {
                msg = parsed.message;
                for x in parsed.errors {
                    if !x.message.is_empty() {
                        msg.push_str(": ");
                        msg.push_str(&x.message);
                    }
                }
            }
            if msg.is_empty() {
                msg = format!("HTTP {status}");
            }
            return Err(PushReqError::Api {
                status,
                message: msg,
            });
        }
        if raw.is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&raw)?))
    }

    async fn request_empty<B: Serialize>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<(), PushReqError> {
        let _: Option<serde_json::Value> = self.request_json(method, path, body).await?;
        Ok(())
    }

    pub async fn branch_sha(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<String, PushReqError> {
        self.ref_sha(owner, name, &format!("refs/heads/{branch}"))
            .await
    }

    pub async fn ref_sha(
        &self,
        owner: &str,
        name: &str,
        git_ref: &str,
    ) -> Result<String, PushReqError> {
        #[derive(Deserialize)]
        struct Obj {
            #[serde(default)]
            sha: String,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            object: Option<Obj>,
        }
        let path = git_ref_path(owner, name, "ref", git_ref);
        match self
            .request_json::<(), Resp>(reqwest::Method::GET, &path, None)
            .await
        {
            Ok(Some(r)) => Ok(r.object.map(|o| o.sha).unwrap_or_default()),
            Ok(None) | Err(PushReqError::NotFound) => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    pub async fn create_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        sha: &str,
    ) -> Result<(), PushReqError> {
        let path = format!(
            "/repos/{}/{}/git/refs",
            path_escape(owner),
            path_escape(name)
        );
        let payload = serde_json::json!({
            "ref": format!("refs/heads/{branch}"),
            "sha": sha,
        });
        self.request_empty(reqwest::Method::POST, &path, Some(&payload))
            .await
    }

    pub async fn fast_forward(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
        sha: &str,
    ) -> Result<(), PushReqError> {
        let path = git_ref_path(owner, name, "refs", &format!("refs/heads/{branch}"));
        let payload = serde_json::json!({
            "sha": sha,
            "force": false,
        });
        self.request_empty(reqwest::Method::PATCH, &path, Some(&payload))
            .await
    }

    pub async fn delete_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<(), PushReqError> {
        self.delete_ref(owner, name, &format!("refs/heads/{branch}"))
            .await
    }

    pub async fn delete_ref(
        &self,
        owner: &str,
        name: &str,
        git_ref: &str,
    ) -> Result<(), PushReqError> {
        let path = git_ref_path(owner, name, "refs", git_ref);
        match self
            .request_empty::<()>(reqwest::Method::DELETE, &path, None)
            .await
        {
            Ok(()) | Err(PushReqError::NotFound) => Ok(()),
            Err(PushReqError::Api { status: 422, .. }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn delete_checkpoint(&self, owner: &str, name: &str, stored: &str) {
        for r in checkpoint_refs(stored) {
            let _ = self.delete_ref(owner, name, &r).await;
        }
    }

    pub async fn get_pull_request(
        &self,
        owner: &str,
        name: &str,
        number: i32,
    ) -> Result<PullRequest, PushReqError> {
        let path = format!(
            "/repos/{}/{}/pulls/{number}",
            path_escape(owner),
            path_escape(name)
        );
        Ok(self
            .request_json::<(), PullRequest>(reqwest::Method::GET, &path, None)
            .await?
            .unwrap_or_default())
    }

    pub async fn commit_tree_sha(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
    ) -> Result<String, PushReqError> {
        #[derive(Deserialize)]
        struct CommitResp {
            #[serde(default)]
            tree: CompareTree,
        }
        let path = format!(
            "/repos/{}/{}/git/commits/{}",
            path_escape(owner),
            path_escape(name),
            path_escape(sha)
        );
        Ok(self
            .request_json::<(), CommitResp>(reqwest::Method::GET, &path, None)
            .await?
            .map(|c| c.tree.sha)
            .unwrap_or_default())
    }

    pub async fn compare(
        &self,
        owner: &str,
        name: &str,
        base: &str,
        head: &str,
    ) -> Result<CompareResult, PushReqError> {
        let path = format!(
            "/repos/{}/{}/compare/{}...{}",
            path_escape(owner),
            path_escape(name),
            escape_branch(base),
            escape_branch(head)
        );
        Ok(self
            .request_json::<(), CompareResult>(reqwest::Method::GET, &path, None)
            .await?
            .unwrap_or_default())
    }

    pub async fn open_pull_request(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<Option<PullRequest>, PushReqError> {
        let head = format!("{owner}:{branch}");
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("state", "open")
            .append_pair("head", &head)
            .append_pair("per_page", "1")
            .finish();
        let path = format!(
            "/repos/{}/{}/pulls?{query}",
            path_escape(owner),
            path_escape(name)
        );
        let prs: Vec<PullRequest> = self
            .request_json::<(), Vec<PullRequest>>(reqwest::Method::GET, &path, None)
            .await?
            .unwrap_or_default();
        Ok(prs.into_iter().next())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_pull_request(
        &self,
        owner: &str,
        name: &str,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<PullRequest, PushReqError> {
        let path = format!("/repos/{}/{}/pulls", path_escape(owner), path_escape(name));
        let payload = serde_json::json!({
            "title": title,
            "head": head,
            "base": base,
            "body": body,
            "draft": draft,
        });
        Ok(self
            .request_json::<_, PullRequest>(reqwest::Method::POST, &path, Some(&payload))
            .await?
            .unwrap_or_default())
    }

    pub async fn update_pull_request(
        &self,
        owner: &str,
        name: &str,
        number: i32,
        title: &str,
        body: &str,
    ) -> Result<Option<PullRequest>, PushReqError> {
        let mut payload = serde_json::Map::new();
        if !title.trim().is_empty() {
            payload.insert(
                "title".to_owned(),
                serde_json::Value::String(title.trim().to_owned()),
            );
        }
        if !body.is_empty() {
            payload.insert(
                "body".to_owned(),
                serde_json::Value::String(body.to_owned()),
            );
        }
        if payload.is_empty() {
            return Ok(None);
        }
        let path = format!(
            "/repos/{}/{}/pulls/{number}",
            path_escape(owner),
            path_escape(name)
        );
        self.request_json(
            reqwest::Method::PATCH,
            &path,
            Some(&serde_json::Value::Object(payload)),
        )
        .await
    }

    /// Transitions a draft pull request to ready for review via GitHub's GraphQL API.
    pub async fn mark_pull_request_ready_for_review(
        &self,
        node_id: &str,
    ) -> Result<(), PushReqError> {
        if node_id.trim().is_empty() {
            return Err(PushReqError::Refusal(
                "GitHub did not return a pull request node_id to mark the draft ready for review."
                    .to_owned(),
            ));
        }
        #[derive(Deserialize)]
        struct GqlErr {
            #[serde(default)]
            message: String,
        }
        #[derive(Deserialize)]
        struct GqlResp {
            #[serde(default)]
            errors: Vec<GqlErr>,
        }
        const MUTATION: &str = "mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }";
        let payload = serde_json::json!({
            "query": MUTATION,
            "variables": { "id": node_id },
        });
        let resp: Option<GqlResp> = self
            .request_json(reqwest::Method::POST, "/graphql", Some(&payload))
            .await?;
        if let Some(r) = resp
            && !r.errors.is_empty()
        {
            let msgs: Vec<String> = r
                .errors
                .into_iter()
                .filter(|e| !e.message.is_empty())
                .map(|e| e.message)
                .collect();
            let msg = if msgs.is_empty() {
                "markPullRequestReadyForReview failed".to_owned()
            } else {
                msgs.join("; ")
            };
            return Err(PushReqError::Api {
                status: 422,
                message: msg,
            });
        }
        Ok(())
    }

    /// Posts a commit status under `context` (for example [`GATE_STATUS_CONTEXT`]),
    /// truncating `description` on a UTF-8 character boundary to GitHub's
    /// 140-character limit.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_commit_status(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
        context: &str,
        state: &str,
        description: &str,
        target_url: Option<&str>,
    ) -> Result<(), PushReqError> {
        let path = format!(
            "/repos/{}/{}/statuses/{}",
            path_escape(owner),
            path_escape(name),
            path_escape(sha)
        );
        let truncated_desc = match description.char_indices().nth(140) {
            Some((idx, _)) => &description[..idx],
            None => description,
        };
        let mut payload = serde_json::Map::new();
        payload.insert(
            "state".to_owned(),
            serde_json::Value::String(state.to_owned()),
        );
        payload.insert(
            "context".to_owned(),
            serde_json::Value::String(context.to_owned()),
        );
        payload.insert(
            "description".to_owned(),
            serde_json::Value::String(truncated_desc.to_owned()),
        );
        if let Some(u) = target_url.map(str::trim).filter(|u| !u.is_empty()) {
            payload.insert(
                "target_url".to_owned(),
                serde_json::Value::String(u.to_owned()),
            );
        }
        self.request_empty(
            reqwest::Method::POST,
            &path,
            Some(&serde_json::Value::Object(payload)),
        )
        .await
    }
}
