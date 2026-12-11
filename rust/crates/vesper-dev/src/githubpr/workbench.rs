//! PR Review Workbench GitHub fetching, check-run logs, review submission,
//! replies, and thread resolution, ported from `server/internal/githubpr/workbench.go`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::Instant;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::approvals::AUTHORED_SEARCH_QUERY;
use super::ci_merge::{PRCISummary, PRCommitStatus, summarize_ci};
use super::null_default;
use super::review_requests::{GitHubPrError, SEARCH_QUERY, Service, path_escape};

const MAX_CHECK_LOG_BYTES: usize = 32 * 1024;
const MAX_FILE_CONTENT_BYTES: usize = 2 * 1024 * 1024;

static ANSI_ESCAPE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").ok()
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchPRItem {
    pub id: String,
    pub owner: String,
    pub repo: String,
    pub repository: String,
    pub number: i32,
    pub title: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub author_login: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_avatar_url: String,
    pub head_ref: String,
    pub base_ref: String,
    pub head_sha: String,
    pub additions: i32,
    pub deletions: i32,
    pub changed_files: i32,
    pub comment_count: i32,
    pub review_thread_count: i32,
    pub unresolved_thread_count: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub review_decision: String,
    pub ci_state: String,
    pub authored: bool,
    pub review_requested: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub direct: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub team: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_push_request_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_review_status: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchFeed {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub viewer_login: String,
    pub scope: String,
    pub synced_at: DateTime<Utc>,
    pub items: Vec<WorkbenchPRItem>,
}

pub(crate) struct CachedWorkbenchFeed {
    pub feed: WorkbenchFeed,
    pub expires: Instant,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRCommit {
    pub sha: String,
    pub message: String,
    pub author: String,
    pub date: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRFile {
    pub filename: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub previous_filename: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub additions: i32,
    #[serde(default)]
    pub deletions: i32,
    #[serde(default)]
    pub changes: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub patch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blob_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRCheckRun {
    pub id: i64,
    pub name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conclusion: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRReviewSummary {
    pub id: i64,
    pub author_login: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub submitted_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRReviewCommentItem {
    pub id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to_id: Option<i64>,
    pub path: String,
    #[serde(default)]
    pub line: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub side: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diff_hunk: String,
    pub author_login: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html_url: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRReviewThreadItem {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thread_node_id: String,
    #[serde(default)]
    pub root_id: i64,
    pub path: String,
    #[serde(default)]
    pub line: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub side: String,
    pub resolved: bool,
    pub outdated: bool,
    pub comments: Vec<PRReviewCommentItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRDetail {
    pub owner: String,
    pub repo: String,
    pub repository: String,
    pub number: i32,
    pub title: String,
    pub body: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mergeable_state: String,
    pub author_login: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_avatar_url: String,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub base_sha: String,
    pub additions: i32,
    pub deletions: i32,
    pub changed_files: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub commits: Vec<PRCommit>,
    pub files: Vec<PRFile>,
    pub check_runs: Vec<PRCheckRun>,
    pub statuses: Vec<PRCommitStatus>,
    pub ci: PRCISummary,
    pub merge_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_can_merge: Option<bool>,
    pub reviews: Vec<PRReviewSummary>,
    pub comments: Vec<PRReviewCommentItem>,
    pub threads: Vec<PRReviewThreadItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRunLog {
    pub check_run_id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conclusion: String,
    pub source: String,
    pub log: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PRFileContent {
    pub path: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub lines: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubmitReviewComment {
    pub path: String,
    pub line: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub side: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub start_side: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubmitReviewInput {
    pub event: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<SubmitReviewComment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmittedReview {
    pub id: i64,
    pub state: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub commit_id: String,
    pub submitted_at: DateTime<Utc>,
}

const WORKBENCH_PR_FRAGMENT: &str = r#"
fragment WorkbenchPR on PullRequest {
  number
  title
  url
  state
  isDraft
  additions
  deletions
  changedFiles
  reviewDecision
  headRefName
  baseRefName
  headRefOid
  createdAt
  updatedAt
  repository { nameWithOwner }
  author { login avatarUrl }
  comments { totalCount }
  reviewThreads(first: 50) {
    totalCount
    nodes { isResolved }
  }
  commits(last: 1) {
    nodes {
      commit {
        statusCheckRollup { state }
      }
    }
  }
  reviewRequests(first: 20) {
    nodes {
      requestedReviewer {
        __typename
        ... on User { login }
        ... on Team { slug }
      }
    }
  }
}"#;

fn normalize_workbench_scope(scope: &str) -> &'static str {
    match scope.trim().to_lowercase().as_str() {
        "review_requested" => "review_requested",
        "authored" => "authored",
        _ => "all",
    }
}

fn map_rollup_state(s: &str) -> &'static str {
    match s.trim().to_uppercase().as_str() {
        "SUCCESS" => "passing",
        "FAILURE" | "ERROR" => "failing",
        "PENDING" | "EXPECTED" => "pending",
        _ => "unknown",
    }
}

pub fn sanitize_and_cap_log(s: &str, max_bytes: usize) -> (String, bool) {
    let cleaned = match ANSI_ESCAPE_RE.as_ref() {
        Some(re) => re.replace_all(s, "").into_owned(),
        None => s.to_owned(),
    };
    let cleaned = cleaned.replace("\r\n", "\n").replace('\r', "\n");
    if cleaned.len() <= max_bytes {
        return (cleaned, false);
    }
    let mut start = cleaned.len() - max_bytes;
    while start < cleaned.len() && !cleaned.is_char_boundary(start) {
        start += 1;
    }
    let mut tail = &cleaned[start..];
    if let Some(idx) = tail.find('\n')
        && idx < 256
    {
        tail = &tail[idx + 1..];
    }
    (tail.to_owned(), true)
}

fn group_comments_into_threads(comments: &[PRReviewCommentItem]) -> Vec<PRReviewThreadItem> {
    let mut by_root: HashMap<i64, usize> = HashMap::new();
    let mut out: Vec<PRReviewThreadItem> = Vec::new();
    for c in comments {
        let root_id = c.in_reply_to_id.filter(|&id| id > 0).unwrap_or(c.id);
        if let Some(&idx) = by_root.get(&root_id) {
            out[idx].comments.push(c.clone());
        } else {
            let idx = out.len();
            by_root.insert(root_id, idx);
            out.push(PRReviewThreadItem {
                thread_node_id: String::new(),
                root_id,
                path: c.path.clone(),
                line: c.line,
                side: c.side.clone(),
                resolved: false,
                outdated: false,
                comments: vec![c.clone()],
            });
        }
    }
    out
}

#[derive(Deserialize, Default)]
struct GqlWbNode {
    #[serde(default, deserialize_with = "null_default")]
    number: i32,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
    #[serde(default, deserialize_with = "null_default")]
    state: String,
    #[serde(default, deserialize_with = "null_default", rename = "isDraft")]
    is_draft: bool,
    #[serde(default, deserialize_with = "null_default")]
    additions: i32,
    #[serde(default, deserialize_with = "null_default")]
    deletions: i32,
    #[serde(default, deserialize_with = "null_default", rename = "changedFiles")]
    changed_files: i32,
    #[serde(default, deserialize_with = "null_default", rename = "reviewDecision")]
    review_decision: String,
    #[serde(default, deserialize_with = "null_default", rename = "headRefName")]
    head_ref_name: String,
    #[serde(default, deserialize_with = "null_default", rename = "baseRefName")]
    base_ref_name: String,
    #[serde(default, deserialize_with = "null_default", rename = "headRefOid")]
    head_ref_oid: String,
    #[serde(default, deserialize_with = "null_default", rename = "createdAt")]
    created_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default", rename = "updatedAt")]
    updated_at: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default")]
    repository: GqlWbRepo,
    #[serde(default, deserialize_with = "null_default")]
    author: Option<GqlWbAuthor>,
    #[serde(default, deserialize_with = "null_default")]
    comments: GqlTotal,
    #[serde(default, deserialize_with = "null_default", rename = "reviewThreads")]
    review_threads: GqlWbThreads,
    #[serde(default, deserialize_with = "null_default")]
    commits: GqlWbCommits,
    #[serde(default, deserialize_with = "null_default", rename = "reviewRequests")]
    review_requests: GqlWbReviewReqs,
}

#[derive(Deserialize, Default)]
struct GqlWbRepo {
    #[serde(default, deserialize_with = "null_default", rename = "nameWithOwner")]
    name_with_owner: String,
}

#[derive(Deserialize, Default)]
struct GqlWbAuthor {
    #[serde(default, deserialize_with = "null_default")]
    login: String,
    #[serde(default, deserialize_with = "null_default", rename = "avatarUrl")]
    avatar_url: String,
}

#[derive(Deserialize, Default)]
struct GqlTotal {
    #[serde(default, deserialize_with = "null_default", rename = "totalCount")]
    total_count: i32,
}

#[derive(Deserialize, Default)]
struct GqlWbThreads {
    #[serde(default, deserialize_with = "null_default", rename = "totalCount")]
    total_count: i32,
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlWbThreadNode>>,
}

#[derive(Deserialize, Default)]
struct GqlWbThreadNode {
    #[serde(default, deserialize_with = "null_default", rename = "isResolved")]
    is_resolved: bool,
}

#[derive(Deserialize, Default)]
struct GqlWbCommits {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlWbCommitNode>>,
}

#[derive(Deserialize, Default)]
struct GqlWbCommitNode {
    #[serde(default, deserialize_with = "null_default")]
    commit: GqlWbCommitInner,
}

#[derive(Deserialize, Default)]
struct GqlWbCommitInner {
    #[serde(
        default,
        deserialize_with = "null_default",
        rename = "statusCheckRollup"
    )]
    status_check_rollup: Option<GqlWbRollup>,
}

#[derive(Deserialize, Default)]
struct GqlWbRollup {
    #[serde(default, deserialize_with = "null_default")]
    state: String,
}

#[derive(Deserialize, Default)]
struct GqlWbReviewReqs {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlWbRevReqNode>>,
}

#[derive(Deserialize, Default)]
struct GqlWbRevReqNode {
    #[serde(
        default,
        deserialize_with = "null_default",
        rename = "requestedReviewer"
    )]
    requested_reviewer: Option<GqlWbReviewer>,
}

#[derive(Deserialize, Default)]
struct GqlWbReviewer {
    #[serde(default, deserialize_with = "null_default", rename = "__typename")]
    type_name: String,
    #[serde(default, deserialize_with = "null_default")]
    login: String,
    #[serde(default, deserialize_with = "null_default")]
    slug: String,
}

#[derive(Deserialize, Default)]
struct GqlWbResp {
    #[serde(default, deserialize_with = "null_default")]
    data: GqlWbData,
    #[serde(default, deserialize_with = "null_default")]
    errors: Vec<GqlWbErr>,
}

#[derive(Deserialize, Default)]
struct GqlWbErr {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Deserialize, Default)]
struct GqlWbData {
    #[serde(default, deserialize_with = "null_default")]
    viewer: GqlWbViewer,
    #[serde(default, deserialize_with = "null_default")]
    search: GqlWbSearch,
    #[serde(default, deserialize_with = "null_default", rename = "reviewRequested")]
    review_requested: GqlWbSearch,
    #[serde(default, deserialize_with = "null_default")]
    authored: GqlWbSearch,
}

#[derive(Deserialize, Default)]
struct GqlWbViewer {
    #[serde(default, deserialize_with = "null_default")]
    login: String,
}

#[derive(Deserialize, Default)]
struct GqlWbSearch {
    #[serde(default, deserialize_with = "null_default")]
    nodes: Vec<Option<GqlWbNode>>,
}

fn convert_workbench_node(
    n: GqlWbNode,
    viewer: &str,
    mut is_authored: bool,
    mut is_review_requested: bool,
) -> WorkbenchPRItem {
    let repo_full = n.repository.name_with_owner;
    let (owner, repo) = repo_full
        .split_once('/')
        .map_or((repo_full.as_str(), ""), |(o, r)| (o, r));
    let (author_login, author_avatar_url) = match n.author {
        Some(a) if !a.login.is_empty() => (a.login, a.avatar_url),
        _ => ("ghost".to_owned(), String::new()),
    };
    if !viewer.is_empty() && author_login.eq_ignore_ascii_case(viewer) {
        is_authored = true;
    }

    let mut direct = false;
    let mut team = false;
    let mut teams = Vec::new();
    let mut seen_team = HashSet::new();
    for rr in n.review_requests.nodes.into_iter().flatten() {
        let Some(rev) = rr.requested_reviewer else {
            continue;
        };
        match rev.type_name.as_str() {
            "User" => {
                if !viewer.is_empty() && rev.login.eq_ignore_ascii_case(viewer) {
                    direct = true;
                    is_review_requested = true;
                }
            }
            "Team" if !rev.slug.is_empty() => {
                team = true;
                let tag = format!("@{}", rev.slug);
                if seen_team.insert(tag.clone()) {
                    teams.push(tag);
                }
            }
            _ => {}
        }
    }
    if is_review_requested && !direct && !team {
        direct = true;
    }

    let unresolved = i32::try_from(
        n.review_threads
            .nodes
            .iter()
            .flatten()
            .filter(|th| !th.is_resolved)
            .count(),
    )
    .unwrap_or(0);

    let ci_state = n
        .commits
        .nodes
        .iter()
        .flatten()
        .next()
        .and_then(|c| c.commit.status_check_rollup.as_ref())
        .map_or("unknown", |r| map_rollup_state(&r.state))
        .to_owned();

    let mut state = n.state.trim().to_lowercase();
    if state.is_empty() {
        state = "open".to_owned();
    }
    if n.is_draft && state == "open" {
        state = "draft".to_owned();
    }

    WorkbenchPRItem {
        id: format!("{repo_full}#{}", n.number),
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        repository: repo_full,
        number: n.number,
        title: n.title,
        url: n.url,
        state,
        draft: n.is_draft,
        author_login,
        author_avatar_url,
        head_ref: n.head_ref_name,
        base_ref: n.base_ref_name,
        head_sha: n.head_ref_oid,
        additions: n.additions,
        deletions: n.deletions,
        changed_files: n.changed_files,
        comment_count: n.comments.total_count,
        review_thread_count: n.review_threads.total_count,
        unresolved_thread_count: unresolved,
        review_decision: n.review_decision,
        ci_state,
        authored: is_authored,
        review_requested: is_review_requested,
        direct,
        team,
        teams,
        created_at: n.created_at,
        updated_at: n.updated_at,
        linked_push_request_id: None,
        local_review_status: String::new(),
    }
}

impl Service {
    /// Returns open GitHub PRs for the PR Review Workbench.
    pub async fn list_workbench_prs(
        &self,
        ws: Uuid,
        token: &str,
        scope: &str,
        refresh: bool,
    ) -> Result<WorkbenchFeed, GitHubPrError> {
        let scope = normalize_workbench_scope(scope);
        let hash = hex::encode(Sha256::digest(token.as_bytes()));
        let key = format!("{ws}/{scope}/{hash}");
        if !refresh
            && let Ok(guard) = self.workbench_cache.lock()
            && let Some(cached) = guard.get(&key)
            && Instant::now() < cached.expires
        {
            return Ok(cached.feed.clone());
        }

        let single_q = format!(
            "query WorkbenchPRsSingle($q: String!) {{ viewer {{ login }} search(query: $q, type: ISSUE, first: 40) {{ nodes {{ ... on PullRequest {{ ...WorkbenchPR }} }} }} }}{WORKBENCH_PR_FRAGMENT}"
        );
        let all_q = format!(
            "query WorkbenchPRs($rq: String!, $aq: String!) {{ viewer {{ login }} reviewRequested: search(query: $rq, type: ISSUE, first: 30) {{ nodes {{ ... on PullRequest {{ ...WorkbenchPR }} }} }} authored: search(query: $aq, type: ISSUE, first: 30) {{ nodes {{ ... on PullRequest {{ ...WorkbenchPR }} }} }} }}{WORKBENCH_PR_FRAGMENT}"
        );

        let raw = match scope {
            "review_requested" => {
                self.graphql(token, &single_q, serde_json::json!({ "q": SEARCH_QUERY }))
                    .await?
            }
            "authored" => {
                self.graphql(
                    token,
                    &single_q,
                    serde_json::json!({ "q": AUTHORED_SEARCH_QUERY }),
                )
                .await?
            }
            _ => {
                self.graphql(
                    token,
                    &all_q,
                    serde_json::json!({ "rq": SEARCH_QUERY, "aq": AUTHORED_SEARCH_QUERY }),
                )
                .await?
            }
        };

        let resp: GqlWbResp = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode GitHub response: {e}")))?;
        if !resp.errors.is_empty()
            && resp.data.search.nodes.is_empty()
            && resp.data.review_requested.nodes.is_empty()
            && resp.data.authored.nodes.is_empty()
        {
            return Err(GitHubPrError::Message(format!(
                "GitHub GraphQL error: {}",
                resp.errors[0].message
            )));
        }

        let viewer = resp.data.viewer.login;
        let mut by_id: HashMap<String, WorkbenchPRItem> = HashMap::new();
        let mut merge = |n: GqlWbNode, is_authored: bool, is_review_requested: bool| {
            if n.number == 0 || n.url.is_empty() {
                return;
            }
            let item = convert_workbench_node(n, &viewer, is_authored, is_review_requested);
            if let Some(existing) = by_id.get_mut(&item.id) {
                existing.authored = existing.authored || item.authored;
                existing.review_requested = existing.review_requested || item.review_requested;
                existing.direct = existing.direct || item.direct;
                existing.team = existing.team || item.team;
                if existing.teams.is_empty() && !item.teams.is_empty() {
                    existing.teams = item.teams;
                }
            } else {
                by_id.insert(item.id.clone(), item);
            }
        };

        match scope {
            "review_requested" => {
                for n in resp.data.search.nodes.into_iter().flatten() {
                    merge(n, false, true);
                }
            }
            "authored" => {
                for n in resp.data.search.nodes.into_iter().flatten() {
                    merge(n, true, false);
                }
            }
            _ => {
                for n in resp.data.review_requested.nodes.into_iter().flatten() {
                    merge(n, false, true);
                }
                for n in resp.data.authored.nodes.into_iter().flatten() {
                    merge(n, true, false);
                }
            }
        }

        let mut items: Vec<WorkbenchPRItem> = by_id.into_values().collect();
        items.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });

        let feed = WorkbenchFeed {
            viewer_login: viewer,
            scope: scope.to_owned(),
            synced_at: Utc::now(),
            items,
        };
        if let Ok(mut guard) = self.workbench_cache.lock() {
            guard.insert(
                key,
                CachedWorkbenchFeed {
                    feed: feed.clone(),
                    expires: Instant::now() + self.effective_ttl(),
                },
            );
        }
        Ok(feed)
    }

    /// Fetches full pull request metadata, commits, files with patches, check
    /// runs, statuses, merge settings, reviews, and review comments/threads.
    pub async fn get_pr_detail(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Result<PRDetail, GitHubPrError> {
        let owner = owner.trim();
        let repo = repo.trim();
        if owner.is_empty() || repo.is_empty() || number <= 0 {
            return Err(GitHubPrError::Message(
                "invalid pull request coordinates".to_owned(),
            ));
        }

        let esc_owner = path_escape(owner);
        let esc_repo = path_escape(repo);
        let pr_path = format!("/repos/{esc_owner}/{esc_repo}/pulls/{number}");
        let (_, pr_raw) = self
            .rest_request(reqwest::Method::GET, &pr_path, token, None)
            .await
            .map_err(|(_, e)| e)?;

        #[derive(Deserialize)]
        struct GhUser {
            #[serde(default)]
            login: String,
            #[serde(default)]
            avatar_url: String,
        }
        #[derive(Deserialize, Default)]
        struct GhRef {
            #[serde(default)]
            r#ref: String,
            #[serde(default)]
            sha: String,
        }
        #[derive(Deserialize)]
        struct GhPr {
            #[serde(default)]
            title: String,
            #[serde(default)]
            body: Option<String>,
            #[serde(default)]
            html_url: String,
            #[serde(default)]
            state: String,
            #[serde(default)]
            draft: bool,
            #[serde(default)]
            merged: bool,
            mergeable: Option<bool>,
            #[serde(default)]
            mergeable_state: String,
            #[serde(default)]
            additions: i32,
            #[serde(default)]
            deletions: i32,
            #[serde(default)]
            changed_files: i32,
            #[serde(default)]
            created_at: DateTime<Utc>,
            #[serde(default)]
            updated_at: DateTime<Utc>,
            user: Option<GhUser>,
            #[serde(default)]
            head: GhRef,
            #[serde(default)]
            base: GhRef,
        }

        let gh_pr: GhPr = serde_json::from_slice(&pr_raw)
            .map_err(|e| GitHubPrError::Message(format!("decode pull request: {e}")))?;

        let (author_login, author_avatar_url) = match gh_pr.user {
            Some(u) if !u.login.is_empty() => (u.login, u.avatar_url),
            _ => ("ghost".to_owned(), String::new()),
        };
        let mut state = gh_pr.state.trim().to_lowercase();
        if gh_pr.merged {
            state = "merged".to_owned();
        } else if gh_pr.draft && state == "open" {
            state = "draft".to_owned();
        }

        let head_sha = gh_pr.head.sha.clone();
        let is_open = state == "open";

        let (
            commits_res,
            files_res,
            checks,
            statuses,
            merge_settings,
            reviews,
            comments,
            gql_threads,
        ) = tokio::join!(
            self.fetch_pr_commits(token, &pr_path),
            self.fetch_pr_files(token, &pr_path),
            async {
                if head_sha.is_empty() {
                    Vec::new()
                } else {
                    self.fetch_check_runs(token, &esc_owner, &esc_repo, &head_sha)
                        .await
                        .unwrap_or_default()
                }
            },
            async {
                if head_sha.is_empty() {
                    Vec::new()
                } else {
                    self.fetch_commit_statuses(token, owner, repo, &head_sha)
                        .await
                        .unwrap_or_default()
                }
            },
            async {
                if is_open {
                    self.fetch_repo_merge_settings(token, owner, repo)
                        .await
                        .ok()
                } else {
                    None
                }
            },
            async {
                self.fetch_pr_reviews(token, &pr_path)
                    .await
                    .unwrap_or_default()
            },
            async {
                self.fetch_pr_comments(token, &pr_path)
                    .await
                    .unwrap_or_default()
            },
            async {
                self.fetch_detail_threads_graphql(token, owner, repo, number)
                    .await
            },
        );

        let commits = commits_res?;
        let files = files_res?;
        let ci = summarize_ci(&checks, &statuses);
        let threads = match gql_threads {
            Some(t) if !t.is_empty() => t,
            _ => group_comments_into_threads(&comments),
        };
        let (merge_methods, viewer_can_merge) = match merge_settings {
            Some(s) => (s.methods, s.can_merge),
            None => (Vec::new(), None),
        };

        Ok(PRDetail {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            repository: format!("{owner}/{repo}"),
            number,
            title: gh_pr.title,
            body: gh_pr.body.unwrap_or_default(),
            url: gh_pr.html_url,
            state,
            draft: gh_pr.draft,
            merged: gh_pr.merged,
            mergeable: gh_pr.mergeable,
            mergeable_state: gh_pr.mergeable_state,
            author_login,
            author_avatar_url,
            head_ref: gh_pr.head.r#ref,
            head_sha,
            base_ref: gh_pr.base.r#ref,
            base_sha: gh_pr.base.sha,
            additions: gh_pr.additions,
            deletions: gh_pr.deletions,
            changed_files: gh_pr.changed_files,
            created_at: gh_pr.created_at,
            updated_at: gh_pr.updated_at,
            commits,
            files,
            check_runs: checks,
            statuses,
            ci,
            merge_methods,
            viewer_can_merge,
            reviews,
            comments,
            threads,
        })
    }

    async fn fetch_pr_commits(
        &self,
        token: &str,
        pr_path: &str,
    ) -> Result<Vec<PRCommit>, GitHubPrError> {
        let (_, raw) = self
            .rest_request(
                reqwest::Method::GET,
                &format!("{pr_path}/commits?per_page=100"),
                token,
                None,
            )
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct AuthorMeta {
            #[serde(default)]
            name: String,
            #[serde(default)]
            date: DateTime<Utc>,
        }
        #[derive(Deserialize)]
        struct CommitInner {
            #[serde(default)]
            message: String,
            #[serde(default)]
            author: Option<AuthorMeta>,
        }
        #[derive(Deserialize)]
        struct UserLogin {
            #[serde(default)]
            login: String,
        }
        #[derive(Deserialize)]
        struct Row {
            #[serde(default)]
            sha: String,
            #[serde(default)]
            html_url: String,
            commit: CommitInner,
            author: Option<UserLogin>,
        }
        let rows: Vec<Row> = serde_json::from_slice(&raw)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let (fallback_name, date) = match r.commit.author {
                    Some(a) => (a.name, a.date),
                    None => (String::new(), Utc::now()),
                };
                let author = r
                    .author
                    .filter(|a| !a.login.is_empty())
                    .map_or(fallback_name, |a| a.login);
                PRCommit {
                    sha: r.sha,
                    message: r.commit.message,
                    author,
                    date,
                    html_url: r.html_url,
                }
            })
            .collect())
    }

    async fn fetch_pr_files(
        &self,
        token: &str,
        pr_path: &str,
    ) -> Result<Vec<PRFile>, GitHubPrError> {
        let (_, raw) = self
            .rest_request(
                reqwest::Method::GET,
                &format!("{pr_path}/files?per_page=100"),
                token,
                None,
            )
            .await
            .map_err(|(_, e)| e)?;
        Ok(serde_json::from_slice(&raw)?)
    }

    pub(crate) async fn fetch_check_runs(
        &self,
        token: &str,
        esc_owner: &str,
        esc_repo: &str,
        head_sha: &str,
    ) -> Result<Vec<PRCheckRun>, GitHubPrError> {
        let path = format!(
            "/repos/{esc_owner}/{esc_repo}/commits/{}/check-runs?per_page=100",
            path_escape(head_sha)
        );
        let (_, raw) = self
            .rest_request(reqwest::Method::GET, &path, token, None)
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize, Default)]
        struct Output {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            summary: Option<String>,
        }
        #[derive(Deserialize)]
        struct Cr {
            id: i64,
            #[serde(default)]
            name: String,
            #[serde(default)]
            status: String,
            #[serde(default)]
            conclusion: Option<String>,
            #[serde(default)]
            details_url: Option<String>,
            #[serde(default)]
            html_url: Option<String>,
            started_at: Option<DateTime<Utc>>,
            completed_at: Option<DateTime<Utc>>,
            #[serde(default)]
            output: Output,
        }
        #[derive(Deserialize)]
        struct Parsed {
            #[serde(default)]
            check_runs: Vec<Cr>,
        }
        let parsed: Parsed = serde_json::from_slice(&raw)?;
        Ok(parsed
            .check_runs
            .into_iter()
            .map(|cr| PRCheckRun {
                id: cr.id,
                name: cr.name,
                status: cr.status,
                conclusion: cr.conclusion.unwrap_or_default(),
                details_url: cr.details_url.unwrap_or_default(),
                html_url: cr.html_url.unwrap_or_default(),
                started_at: cr.started_at,
                completed_at: cr.completed_at,
                title: cr.output.title.unwrap_or_default(),
                summary: cr.output.summary.unwrap_or_default(),
            })
            .collect())
    }

    async fn fetch_pr_reviews(
        &self,
        token: &str,
        pr_path: &str,
    ) -> Result<Vec<PRReviewSummary>, GitHubPrError> {
        let (_, raw) = self
            .rest_request(
                reqwest::Method::GET,
                &format!("{pr_path}/reviews?per_page=100"),
                token,
                None,
            )
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct U {
            #[serde(default)]
            login: String,
        }
        #[derive(Deserialize)]
        struct Row {
            id: i64,
            #[serde(default)]
            state: String,
            #[serde(default)]
            body: Option<String>,
            #[serde(default)]
            submitted_at: DateTime<Utc>,
            #[serde(default)]
            html_url: String,
            user: Option<U>,
        }
        let rows: Vec<Row> = serde_json::from_slice(&raw)?;
        Ok(rows
            .into_iter()
            .map(|r| PRReviewSummary {
                id: r.id,
                author_login: r
                    .user
                    .filter(|u| !u.login.is_empty())
                    .map_or_else(|| "ghost".to_owned(), |u| u.login),
                state: r.state,
                body: r.body.unwrap_or_default(),
                submitted_at: r.submitted_at,
                html_url: r.html_url,
            })
            .collect())
    }

    async fn fetch_pr_comments(
        &self,
        token: &str,
        pr_path: &str,
    ) -> Result<Vec<PRReviewCommentItem>, GitHubPrError> {
        let (_, raw) = self
            .rest_request(
                reqwest::Method::GET,
                &format!("{pr_path}/comments?per_page=100"),
                token,
                None,
            )
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct U {
            #[serde(default)]
            login: String,
        }
        #[derive(Deserialize)]
        struct Row {
            id: i64,
            #[serde(default)]
            node_id: String,
            in_reply_to_id: Option<i64>,
            #[serde(default)]
            path: String,
            line: Option<i32>,
            original_line: Option<i32>,
            #[serde(default)]
            side: String,
            #[serde(default)]
            diff_hunk: String,
            #[serde(default)]
            body: String,
            #[serde(default)]
            html_url: String,
            #[serde(default)]
            created_at: DateTime<Utc>,
            #[serde(default)]
            updated_at: DateTime<Utc>,
            user: Option<U>,
        }
        let rows: Vec<Row> = serde_json::from_slice(&raw)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let line = r
                    .line
                    .filter(|&l| l > 0)
                    .or_else(|| r.original_line.filter(|&l| l > 0))
                    .unwrap_or(0);
                let side = if r.side.is_empty() {
                    "RIGHT".to_owned()
                } else {
                    r.side
                };
                PRReviewCommentItem {
                    id: r.id,
                    node_id: r.node_id,
                    in_reply_to_id: r.in_reply_to_id,
                    path: r.path,
                    line,
                    side,
                    diff_hunk: r.diff_hunk,
                    author_login: r
                        .user
                        .filter(|u| !u.login.is_empty())
                        .map_or_else(|| "ghost".to_owned(), |u| u.login),
                    body: r.body,
                    html_url: r.html_url,
                    created_at: r.created_at,
                    updated_at: r.updated_at,
                }
            })
            .collect())
    }

    async fn fetch_detail_threads_graphql(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        number: i32,
    ) -> Option<Vec<PRReviewThreadItem>> {
        const QUERY: &str = r#"query PRDetailThreads($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 50) {
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          originalLine
          diffSide
          comments(first: 20) {
            nodes {
              databaseId
              id
              body
              url
              diffHunk
              createdAt
              updatedAt
              author { login }
            }
          }
        }
      }
    }
  }
}"#;
        let raw = self
            .graphql(
                token,
                QUERY,
                serde_json::json!({ "owner": owner, "repo": repo, "number": number }),
            )
            .await
            .ok()?;

        #[derive(Deserialize)]
        struct Author {
            #[serde(default, deserialize_with = "null_default")]
            login: String,
        }
        #[derive(Deserialize)]
        struct CommentNode {
            #[serde(default, deserialize_with = "null_default", rename = "databaseId")]
            database_id: i64,
            #[serde(default, deserialize_with = "null_default")]
            id: String,
            #[serde(default, deserialize_with = "null_default")]
            body: String,
            #[serde(default, deserialize_with = "null_default")]
            url: String,
            #[serde(default, deserialize_with = "null_default", rename = "diffHunk")]
            diff_hunk: String,
            #[serde(default, deserialize_with = "null_default", rename = "createdAt")]
            created_at: DateTime<Utc>,
            #[serde(default, deserialize_with = "null_default", rename = "updatedAt")]
            updated_at: DateTime<Utc>,
            #[serde(default, deserialize_with = "null_default")]
            author: Option<Author>,
        }
        #[derive(Deserialize, Default)]
        struct CommentConn {
            #[serde(default, deserialize_with = "null_default")]
            nodes: Vec<Option<CommentNode>>,
        }
        #[derive(Deserialize)]
        struct ThreadNode {
            #[serde(default, deserialize_with = "null_default")]
            id: String,
            #[serde(default, deserialize_with = "null_default", rename = "isResolved")]
            is_resolved: bool,
            #[serde(default, deserialize_with = "null_default", rename = "isOutdated")]
            is_outdated: bool,
            #[serde(default, deserialize_with = "null_default")]
            path: String,
            #[serde(default, deserialize_with = "null_default")]
            line: Option<i32>,
            #[serde(default, deserialize_with = "null_default", rename = "originalLine")]
            original_line: Option<i32>,
            #[serde(default, deserialize_with = "null_default", rename = "diffSide")]
            diff_side: String,
            #[serde(default, deserialize_with = "null_default")]
            comments: CommentConn,
        }
        #[derive(Deserialize, Default)]
        struct ThreadConn {
            #[serde(default, deserialize_with = "null_default")]
            nodes: Vec<Option<ThreadNode>>,
        }
        #[derive(Deserialize)]
        struct PrNode {
            #[serde(default, deserialize_with = "null_default", rename = "reviewThreads")]
            review_threads: ThreadConn,
        }
        #[derive(Deserialize)]
        struct RepoNode {
            #[serde(default, rename = "pullRequest")]
            pull_request: Option<PrNode>,
        }
        #[derive(Deserialize)]
        struct Data {
            repository: Option<RepoNode>,
        }
        #[derive(Deserialize)]
        struct Resp {
            data: Option<Data>,
        }

        let resp: Resp = serde_json::from_slice(&raw).ok()?;
        let nodes = resp.data?.repository?.pull_request?.review_threads.nodes;
        let out = nodes
            .into_iter()
            .flatten()
            .map(|n| {
                let line = n
                    .line
                    .filter(|&l| l > 0)
                    .or_else(|| n.original_line.filter(|&l| l > 0))
                    .unwrap_or(0);
                let side = if n.diff_side.is_empty() {
                    "RIGHT".to_owned()
                } else {
                    n.diff_side
                };
                let root_id = n
                    .comments
                    .nodes
                    .iter()
                    .flatten()
                    .next()
                    .map_or(0, |c| c.database_id);
                let comments = n
                    .comments
                    .nodes
                    .into_iter()
                    .flatten()
                    .map(|c| PRReviewCommentItem {
                        id: c.database_id,
                        node_id: c.id,
                        in_reply_to_id: None,
                        path: n.path.clone(),
                        line,
                        side: side.clone(),
                        diff_hunk: c.diff_hunk,
                        author_login: c
                            .author
                            .filter(|a| !a.login.is_empty())
                            .map_or_else(|| "ghost".to_owned(), |a| a.login),
                        body: c.body,
                        html_url: c.url,
                        created_at: c.created_at,
                        updated_at: c.updated_at,
                    })
                    .collect();
                PRReviewThreadItem {
                    thread_node_id: n.id,
                    root_id,
                    path: n.path,
                    line,
                    side,
                    resolved: n.is_resolved,
                    outdated: n.is_outdated,
                    comments,
                }
            })
            .collect();
        Some(out)
    }

    /// Fetches the Actions job log for `check_run_id`, falling back to the
    /// check run's output and annotations.
    pub async fn get_check_run_log(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        check_run_id: i64,
    ) -> Result<CheckRunLog, GitHubPrError> {
        let owner = owner.trim();
        let repo = repo.trim();
        if owner.is_empty() || repo.is_empty() || check_run_id <= 0 {
            return Err(GitHubPrError::Message(
                "invalid check run parameters".to_owned(),
            ));
        }
        let esc_owner = path_escape(owner);
        let esc_repo = path_escape(repo);

        // 1. Try GitHub Actions job logs endpoint.
        let log_url = format!(
            "{}/repos/{esc_owner}/{esc_repo}/actions/jobs/{check_run_id}/logs",
            self.effective_base_url()
        );
        let mut req = self
            .client
            .get(&log_url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "vesper");
        if !token.is_empty() {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        if let Ok(res) = req.send().await
            && res.status().as_u16() == 200
            && let Ok(bytes) = res.bytes().await
        {
            let text = String::from_utf8_lossy(&bytes);
            if !text.trim().is_empty() {
                let (cleaned, truncated) = sanitize_and_cap_log(&text, MAX_CHECK_LOG_BYTES);
                return Ok(CheckRunLog {
                    check_run_id,
                    name: String::new(),
                    status: String::new(),
                    conclusion: String::new(),
                    source: "actions_log".to_owned(),
                    log: cleaned,
                    truncated,
                });
            }
        }

        // 2. Fallback to Check Run output + annotations.
        let cr_path = format!("/repos/{esc_owner}/{esc_repo}/check-runs/{check_run_id}");
        let (_, raw) = self
            .rest_request(reqwest::Method::GET, &cr_path, token, None)
            .await
            .map_err(|(_, e)| e)?;

        #[derive(Deserialize, Default)]
        struct Out {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            summary: Option<String>,
            #[serde(default)]
            text: Option<String>,
        }
        #[derive(Deserialize)]
        struct Cr {
            #[serde(default)]
            name: String,
            #[serde(default)]
            status: String,
            #[serde(default)]
            conclusion: Option<String>,
            #[serde(default)]
            output: Out,
        }
        let cr: Cr = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode check run: {e}")))?;

        let mut buf = String::new();
        for part in [cr.output.title, cr.output.summary, cr.output.text]
            .into_iter()
            .flatten()
        {
            if !part.is_empty() {
                buf.push_str(&part);
                buf.push('\n');
            }
        }

        if let Ok((_, ann_raw)) = self
            .rest_request(
                reqwest::Method::GET,
                &format!("{cr_path}/annotations?per_page=50"),
                token,
                None,
            )
            .await
        {
            #[derive(Deserialize)]
            struct Ann {
                #[serde(default)]
                path: String,
                #[serde(default)]
                start_line: i32,
                #[serde(default)]
                annotation_level: String,
                #[serde(default)]
                message: String,
            }
            if let Ok(anns) = serde_json::from_slice::<Vec<Ann>>(&ann_raw)
                && !anns.is_empty()
            {
                buf.push_str("\n--- Annotations ---\n");
                for a in anns {
                    let _ = writeln!(
                        buf,
                        "[{}] {}:{}: {}",
                        a.annotation_level, a.path, a.start_line, a.message
                    );
                }
            }
        }

        let (cleaned, truncated) = sanitize_and_cap_log(buf.trim(), MAX_CHECK_LOG_BYTES);
        Ok(CheckRunLog {
            check_run_id,
            name: cr.name,
            status: cr.status,
            conclusion: cr.conclusion.unwrap_or_default(),
            source: "check_run_output".to_owned(),
            log: cleaned,
            truncated,
        })
    }

    /// Fetches a text file from GitHub at `git_ref` and returns its lines for
    /// expanding unchanged context in PR Workbench diff gaps.
    pub async fn get_file_content(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        path: &str,
        git_ref: &str,
    ) -> Result<PRFileContent, GitHubPrError> {
        let owner = owner.trim();
        let repo = repo.trim();
        if owner.is_empty() || repo.is_empty() {
            return Err(vesper_core::error::AppError::invalid(
                "pull_request",
                "owner and repo are required",
            )
            .into());
        }
        let path = validate_repo_file_path(path)?;
        let git_ref = validate_git_ref(git_ref)?;

        let esc_owner = path_escape(owner);
        let esc_repo = path_escape(repo);
        let esc_path = path
            .split('/')
            .map(path_escape)
            .collect::<Vec<_>>()
            .join("/");
        let esc_ref = path_escape(&git_ref);
        let url = format!(
            "{}/repos/{esc_owner}/{esc_repo}/contents/{esc_path}?ref={esc_ref}",
            self.effective_base_url()
        );

        let mut req = self
            .client
            .get(&url)
            .header("Accept", "application/vnd.github.raw+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "vesper");
        if !token.is_empty() {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let res = req
            .send()
            .await
            .map_err(|e| GitHubPrError::Message(format!("GitHub request failed: {e}")))?;
        let status = res.status().as_u16();
        let bytes = res.bytes().await?;
        if status == 404 {
            return Err(vesper_core::error::AppError::not_found().into());
        }
        if !(200..300).contains(&status) {
            #[derive(Deserialize)]
            struct ApiErr {
                #[serde(default)]
                message: String,
            }
            let msg = serde_json::from_slice::<ApiErr>(&bytes)
                .ok()
                .filter(|e| !e.message.is_empty())
                .map(|e| format!("GitHub answered {status}: {}", e.message))
                .unwrap_or_else(|| format!("GitHub answered {status}"));
            return Err(GitHubPrError::Message(msg));
        }

        let (lines, truncated) = split_file_lines(&bytes, MAX_FILE_CONTENT_BYTES)?;
        Ok(PRFileContent {
            path,
            git_ref,
            lines,
            truncated,
        })
    }

    /// Submits a pull request review (`APPROVE`, `REQUEST_CHANGES`, or `COMMENT`)
    /// with optional inline comments to GitHub.
    pub async fn submit_pr_review(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        number: i32,
        input: SubmitReviewInput,
    ) -> Result<SubmittedReview, GitHubPrError> {
        let mut event = input.event.trim().to_uppercase();
        if event.is_empty() {
            event = "COMMENT".to_owned();
        }
        if !matches!(event.as_str(), "APPROVE" | "REQUEST_CHANGES" | "COMMENT") {
            return Err(GitHubPrError::Message(format!(
                "invalid review event {:?}",
                input.event
            )));
        }

        let mut payload = serde_json::Map::new();
        payload.insert("event".to_owned(), serde_json::Value::String(event));
        payload.insert("body".to_owned(), serde_json::Value::String(input.body));
        if !input.commit_id.trim().is_empty() {
            payload.insert(
                "commit_id".to_owned(),
                serde_json::Value::String(input.commit_id.trim().to_owned()),
            );
        }
        if !input.comments.is_empty() {
            let comments: Vec<serde_json::Value> = input
                .comments
                .into_iter()
                .map(|c| {
                    let side = if c.side.trim().eq_ignore_ascii_case("LEFT") {
                        "LEFT"
                    } else {
                        "RIGHT"
                    };
                    let mut item = serde_json::Map::new();
                    item.insert("path".to_owned(), serde_json::Value::String(c.path));
                    item.insert("line".to_owned(), serde_json::Value::Number(c.line.into()));
                    item.insert(
                        "side".to_owned(),
                        serde_json::Value::String(side.to_owned()),
                    );
                    item.insert("body".to_owned(), serde_json::Value::String(c.body));
                    if let Some(sl) = c.start_line
                        && sl > 0
                        && sl < c.line
                    {
                        item.insert(
                            "start_line".to_owned(),
                            serde_json::Value::Number(sl.into()),
                        );
                        let start_side = match c.start_side.trim().to_uppercase().as_str() {
                            "LEFT" => "LEFT",
                            "RIGHT" => "RIGHT",
                            _ => side,
                        };
                        item.insert(
                            "start_side".to_owned(),
                            serde_json::Value::String(start_side.to_owned()),
                        );
                    }
                    serde_json::Value::Object(item)
                })
                .collect();
            payload.insert("comments".to_owned(), serde_json::Value::Array(comments));
        }

        let path = format!(
            "/repos/{}/{}/pulls/{number}/reviews",
            path_escape(owner),
            path_escape(repo)
        );
        let (_, raw) = self
            .rest_request(
                reqwest::Method::POST,
                &path,
                token,
                Some(&serde_json::Value::Object(payload)),
            )
            .await
            .map_err(|(_, e)| e)?;
        let out: SubmittedReview = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode submitted review: {e}")))?;
        Ok(out)
    }

    /// Posts a reply to an existing inline pull request review comment.
    pub async fn reply_to_review_comment(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        number: i32,
        in_reply_to_id: i64,
        body: &str,
    ) -> Result<PRReviewCommentItem, GitHubPrError> {
        let body = body.trim();
        if body.is_empty() || in_reply_to_id <= 0 {
            return Err(GitHubPrError::Message(
                "reply body and in_reply_to_id are required".to_owned(),
            ));
        }
        let path = format!(
            "/repos/{}/{}/pulls/{number}/comments/{in_reply_to_id}/replies",
            path_escape(owner),
            path_escape(repo)
        );
        let payload = serde_json::json!({ "body": body });
        let (_, raw) = self
            .rest_request(reqwest::Method::POST, &path, token, Some(&payload))
            .await
            .map_err(|(_, e)| e)?;
        #[derive(Deserialize)]
        struct U {
            #[serde(default)]
            login: String,
        }
        #[derive(Deserialize)]
        struct Gh {
            id: i64,
            #[serde(default)]
            node_id: String,
            in_reply_to_id: Option<i64>,
            #[serde(default)]
            path: String,
            line: Option<i32>,
            #[serde(default)]
            side: String,
            #[serde(default)]
            diff_hunk: String,
            #[serde(default)]
            body: String,
            #[serde(default)]
            html_url: String,
            #[serde(default)]
            created_at: DateTime<Utc>,
            #[serde(default)]
            updated_at: DateTime<Utc>,
            user: Option<U>,
        }
        let gh: Gh = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode reply comment: {e}")))?;
        Ok(PRReviewCommentItem {
            id: gh.id,
            node_id: gh.node_id,
            in_reply_to_id: gh.in_reply_to_id,
            path: gh.path,
            line: gh.line.unwrap_or(0),
            side: gh.side,
            diff_hunk: gh.diff_hunk,
            author_login: gh
                .user
                .filter(|u| !u.login.is_empty())
                .map_or_else(|| "ghost".to_owned(), |u| u.login),
            body: gh.body,
            html_url: gh.html_url,
            created_at: gh.created_at,
            updated_at: gh.updated_at,
        })
    }

    /// Resolves or unresolves a GitHub pull request review thread by its GraphQL node ID.
    pub async fn resolve_review_thread(
        &self,
        token: &str,
        thread_node_id: &str,
        resolved: bool,
    ) -> Result<(), GitHubPrError> {
        let thread_node_id = thread_node_id.trim();
        if thread_node_id.is_empty() {
            return Err(GitHubPrError::Message(
                "thread_node_id is required".to_owned(),
            ));
        }
        const RESOLVE: &str = r#"mutation ResolveReviewThread($threadId: ID!) {
  resolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}"#;
        const UNRESOLVE: &str = r#"mutation UnresolveReviewThread($threadId: ID!) {
  unresolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}"#;
        let query = if resolved { RESOLVE } else { UNRESOLVE };
        let raw = self
            .graphql(
                token,
                query,
                serde_json::json!({ "threadId": thread_node_id }),
            )
            .await?;
        #[derive(Deserialize)]
        struct ErrItem {
            #[serde(default, deserialize_with = "null_default")]
            message: String,
        }
        #[derive(Deserialize, Default)]
        struct Resp {
            #[serde(default, deserialize_with = "null_default")]
            errors: Vec<ErrItem>,
        }
        let resp: Resp = serde_json::from_slice(&raw)
            .map_err(|e| GitHubPrError::Message(format!("decode GraphQL response: {e}")))?;
        if !resp.errors.is_empty() {
            return Err(GitHubPrError::Message(format!(
                "GitHub GraphQL error: {}",
                resp.errors[0].message
            )));
        }
        Ok(())
    }
}

/// Validates a repository-relative file path before interpolating it into a
/// GitHub Contents API path. Refuses empty paths, leading slashes, backslashes,
/// control characters, and `.`/`..` path-traversal segments.
pub fn validate_repo_file_path(raw: &str) -> Result<String, vesper_core::error::AppError> {
    let path = raw.trim();
    if path.is_empty()
        || path.len() > 1024
        || path.starts_with('/')
        || path.contains('\\')
        || path.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(vesper_core::error::AppError::invalid(
            "path",
            "a valid repository-relative file path is required",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(vesper_core::error::AppError::invalid(
                "path",
                "a valid repository-relative file path is required",
            ));
        }
    }
    Ok(path.to_owned())
}

/// Validates a Git commit SHA or ref name before passing it as `?ref=`.
pub fn validate_git_ref(raw: &str) -> Result<String, vesper_core::error::AppError> {
    let git_ref = raw.trim();
    if git_ref.is_empty()
        || git_ref.len() > 256
        || git_ref.contains("..")
        || git_ref
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'?' || b == b'#' || b == b'\\')
    {
        return Err(vesper_core::error::AppError::invalid(
            "ref",
            "a valid git ref or commit SHA is required",
        ));
    }
    Ok(git_ref.to_owned())
}

fn split_file_lines(
    raw: &[u8],
    max_bytes: usize,
) -> Result<(Vec<String>, bool), vesper_core::error::AppError> {
    let probe_len = raw.len().min(8192);
    if raw[..probe_len].contains(&0) {
        return Err(vesper_core::error::AppError::invalid(
            "path",
            "binary files cannot be expanded inline",
        ));
    }
    let truncated = raw.len() > max_bytes;
    let slice = if truncated { &raw[..max_bytes] } else { raw };
    let text = String::from_utf8_lossy(slice);
    if text.is_empty() {
        return Ok((Vec::new(), truncated));
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .collect();
    if truncated {
        if lines.len() > 1 {
            lines.pop();
        }
    } else if text.ends_with('\n') {
        lines.pop();
    }
    Ok((lines, truncated))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    // GitHub returns `null` for search nodes the token can't see and for
    // nullable objects; Go's decoder treats them as zero values.
    #[test]
    fn workbench_response_tolerates_null_nodes_and_objects() {
        let raw = r#"{"data":{"viewer":null,
          "search":{"nodes":[null]},
          "reviewRequested":{"nodes":[null,
            {"number":5,"title":null,"url":"https://github.com/o/r/pull/5","state":null,
             "isDraft":null,"additions":null,"reviewDecision":null,"createdAt":null,
             "repository":null,"author":null,"comments":null,
             "reviewThreads":{"totalCount":null,"nodes":[null,{"isResolved":null},{"isResolved":true}]},
             "commits":{"nodes":[null,{"commit":null},
               {"commit":{"statusCheckRollup":null}}]},
             "reviewRequests":{"nodes":[null,{"requestedReviewer":null}]}},
            {"number":6,"url":"u","reviewThreads":null,"commits":null,"reviewRequests":null}
          ]},
          "authored":null},"errors":null}"#;
        let resp: GqlWbResp = serde_json::from_str(raw).unwrap();
        assert_eq!(resp.data.viewer.login, "");
        assert!(resp.data.authored.nodes.is_empty());
        assert!(resp.errors.is_empty());
        let nodes: Vec<GqlWbNode> = resp
            .data
            .review_requested
            .nodes
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].repository.name_with_owner, "");
        assert!(nodes[0].author.is_none());
        assert_eq!(nodes[0].comments.total_count, 0);
        assert_eq!(nodes[0].review_threads.nodes.iter().flatten().count(), 2);
        assert!(nodes[1].commits.nodes.is_empty());

        let item = convert_workbench_node(nodes.into_iter().next().unwrap(), "me", false, true);
        assert_eq!(item.author_login, "ghost");
        assert_eq!(item.unresolved_thread_count, 1);
        assert_eq!(item.ci_state, "unknown");
    }

    #[tokio::test]
    async fn detail_threads_tolerate_null_nodes_and_objects() {
        let body = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[
            null,
            {"id":"T1","isResolved":null,"isOutdated":null,"path":null,"line":null,
             "originalLine":null,"diffSide":null,
             "comments":{"nodes":[null,
               {"databaseId":9,"id":"C1","body":null,"url":null,"diffHunk":null,
                "createdAt":null,"updatedAt":null,"author":null}]}},
            {"id":"T2","comments":null}
        ]}}}}}"#;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = Arc::new(body.to_owned());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let body = Arc::clone(&body);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32768];
                    let _ = stream.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        let svc = Service::new(format!("http://{addr}"));
        let threads = svc
            .fetch_detail_threads_graphql("tok", "o", "r", 1)
            .await
            .expect("threads decode");
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].thread_node_id, "T1");
        assert_eq!(threads[0].root_id, 9);
        assert_eq!(threads[0].comments.len(), 1);
        assert_eq!(threads[0].comments[0].author_login, "ghost");
        assert!(threads[1].comments.is_empty());
    }

    #[test]
    fn validate_file_path_and_ref_reject_traversal() {
        assert_eq!(
            validate_repo_file_path("src/main.rs").unwrap(),
            "src/main.rs"
        );
        assert!(validate_repo_file_path("").is_err());
        assert!(validate_repo_file_path("/etc/passwd").is_err());
        assert!(validate_repo_file_path("../secret").is_err());
        assert!(validate_repo_file_path("a/../b").is_err());
        assert!(validate_repo_file_path("a//b").is_err());

        assert_eq!(validate_git_ref("abc1234").unwrap(), "abc1234");
        assert!(validate_git_ref("").is_err());
        assert!(validate_git_ref("main?foo=1").is_err());
        assert!(validate_git_ref("a..b").is_err());
    }

    #[test]
    fn split_file_lines_normalizes_crlf_and_rejects_binary() {
        let (lines, trunc) = split_file_lines(b"one\r\ntwo\r\nthree\r\n", 1024).unwrap();
        assert_eq!(lines, vec!["one", "two", "three"]);
        assert!(!trunc);

        let (lines, trunc) = split_file_lines(b"one\ntwo\nthree\n", 10).unwrap();
        assert_eq!(lines, vec!["one", "two"]);
        assert!(trunc);

        assert!(split_file_lines(b"abc\0def", 1024).is_err());
    }

    #[tokio::test]
    async fn get_file_content_fetches_raw_lines_and_handles_404() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32768];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]);
                    let first = raw.lines().next().unwrap_or_default();
                    let path = first.split_whitespace().nth(1).unwrap_or("/");
                    let (status, body) = if path
                        == "/repos/acme/vesper/contents/src/hello%20world.rs?ref=deadbeef"
                        && raw.contains("accept: application/vnd.github.raw+json")
                    {
                        (200, "fn main() {\r\n    println!(\"hi\");\r\n}\r\n")
                    } else if path.contains("missing.rs") {
                        (404, r#"{"message":"Not Found"}"#)
                    } else {
                        (400, r#"{"message":"unexpected request"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        let svc = Service::new(format!("http://{addr}"));
        let content = svc
            .get_file_content("tok", "acme", "vesper", "src/hello world.rs", "deadbeef")
            .await
            .expect("file content");
        assert_eq!(content.path, "src/hello world.rs");
        assert_eq!(content.git_ref, "deadbeef");
        assert_eq!(
            content.lines,
            vec!["fn main() {", "    println!(\"hi\");", "}"]
        );
        assert!(!content.truncated);

        let err = svc
            .get_file_content("tok", "acme", "vesper", "src/missing.rs", "deadbeef")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubPrError::App(_)));
    }
}
