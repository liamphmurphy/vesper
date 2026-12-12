//! PR Workbench and Recordings REST API services (Wave 4b).

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

fn append_query_params(base: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base.to_string();
    }
    let query = params
        .iter()
        .map(|(k, v)| format!("{k}={}", percent_encode_component(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}")
}

fn default_true() -> bool {
    true
}

fn default_one() -> i64 {
    1
}

fn default_none_str() -> String {
    "none".to_string()
}

fn default_open() -> String {
    "open".to_string()
}

fn default_all() -> String {
    "all".to_string()
}

fn default_unknown() -> String {
    "unknown".to_string()
}

fn default_modified() -> String {
    "modified".to_string()
}

fn default_unviewed() -> String {
    "unviewed".to_string()
}

fn default_code() -> String {
    "code".to_string()
}

fn default_low() -> String {
    "low".to_string()
}

fn default_right() -> String {
    "RIGHT".to_string()
}

fn default_completed() -> String {
    "completed".to_string()
}

fn default_user() -> String {
    "user".to_string()
}

fn default_draft() -> String {
    "draft".to_string()
}

fn default_comment() -> String {
    "COMMENT".to_string()
}

fn default_check_run_output() -> String {
    "check_run_output".to_string()
}

fn default_untitled_recording() -> String {
    "Untitled Recording".to_string()
}

fn default_meeting() -> String {
    "meeting".to_string()
}

fn default_ready() -> String {
    "ready".to_string()
}

fn default_speaker() -> String {
    "Speaker".to_string()
}

fn default_unmatched() -> String {
    "unmatched".to_string()
}

fn default_reminders() -> String {
    "Reminders".to_string()
}

// MARK: - PR Workbench DTOs

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWorkbenchPrItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_open")]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub author_avatar_url: String,
    #[serde(default)]
    pub head_ref: String,
    #[serde(default)]
    pub base_ref: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub changed_files: i64,
    #[serde(default)]
    pub comment_count: i64,
    #[serde(default)]
    pub review_thread_count: i64,
    #[serde(default)]
    pub unresolved_thread_count: i64,
    #[serde(default)]
    pub review_decision: String,
    #[serde(default = "default_unknown")]
    pub ci_state: String,
    #[serde(default)]
    pub authored: bool,
    #[serde(default)]
    pub review_requested: bool,
    #[serde(default)]
    pub direct: bool,
    #[serde(default)]
    pub team: bool,
    #[serde(default)]
    pub teams: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub linked_push_request_id: Option<String>,
    #[serde(default)]
    pub local_review_status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWorkbenchPrFeed {
    #[serde(default = "default_true")]
    pub configured: bool,
    #[serde(default)]
    pub viewer_login: String,
    #[serde(default = "default_all")]
    pub scope: String,
    #[serde(default)]
    pub synced_at: String,
    #[serde(default)]
    pub items: Vec<ApiWorkbenchPrItem>,
    #[serde(default)]
    pub pending_reviews: Vec<ApiPrReviewRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCommit {
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub html_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrFile {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub previous_filename: String,
    #[serde(default = "default_modified")]
    pub status: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub changes: i64,
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub blob_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCheckRun {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: String,
    #[serde(default)]
    pub details_url: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCommitStatus {
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub target_url: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCiSummary {
    #[serde(default = "default_none_str")]
    pub state: String,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub passing: i64,
    #[serde(default)]
    pub failing: i64,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub skipped: i64,
}

impl Default for ApiPrCiSummary {
    fn default() -> Self {
        Self {
            state: default_none_str(),
            total: 0,
            passing: 0,
            failing: 0,
            pending: 0,
            skipped: 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrMergeResult {
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub method: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrCheckRunLog {
    #[serde(default)]
    pub check_run_id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: String,
    #[serde(default = "default_check_run_output")]
    pub source: String,
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewSummary {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub submitted_at: String,
    #[serde(default)]
    pub html_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewCommentItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub in_reply_to_id: Option<i64>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: i64,
    #[serde(default = "default_right")]
    pub side: String,
    #[serde(default)]
    pub diff_hunk: String,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewThreadItem {
    #[serde(default)]
    pub thread_node_id: String,
    #[serde(default)]
    pub root_id: i64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: i64,
    #[serde(default = "default_right")]
    pub side: String,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub outdated: bool,
    #[serde(default)]
    pub comments: Vec<ApiPrReviewCommentItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrDetail {
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_open")]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub mergeable: Option<bool>,
    #[serde(default)]
    pub mergeable_state: String,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub author_avatar_url: String,
    #[serde(default)]
    pub head_ref: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub base_ref: String,
    #[serde(default)]
    pub base_sha: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub changed_files: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub commits: Vec<ApiPrCommit>,
    #[serde(default)]
    pub files: Vec<ApiPrFile>,
    #[serde(default)]
    pub check_runs: Vec<ApiPrCheckRun>,
    #[serde(default)]
    pub statuses: Vec<ApiPrCommitStatus>,
    #[serde(default)]
    pub ci: ApiPrCiSummary,
    #[serde(default)]
    pub merge_methods: Vec<String>,
    #[serde(default)]
    pub viewer_can_merge: Option<bool>,
    #[serde(default)]
    pub reviews: Vec<ApiPrReviewSummary>,
    #[serde(default)]
    pub comments: Vec<ApiPrReviewCommentItem>,
    #[serde(default)]
    pub threads: Vec<ApiPrReviewThreadItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub repo_owner: String,
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub pr_number: i64,
    #[serde(default)]
    pub pr_url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub base_sha: String,
    #[serde(default = "default_comment")]
    pub draft_event: String,
    #[serde(default)]
    pub draft_body: String,
    #[serde(default = "default_draft")]
    pub status: String,
    #[serde(default)]
    pub submitted_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewCommentRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub review_id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_one")]
    pub line: i64,
    #[serde(default = "default_right")]
    pub side: String,
    #[serde(default)]
    pub start_line: Option<i64>,
    #[serde(default)]
    pub body: String,
    #[serde(default = "default_user")]
    pub source: String,
    #[serde(default)]
    pub angle: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default = "default_draft")]
    pub status: String,
    #[serde(default)]
    pub github_comment_id: Option<i64>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrPreReviewRun {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub review_id: Option<String>,
    #[serde(default)]
    pub repo_owner: String,
    #[serde(default)]
    pub repo_name: String,
    #[serde(default)]
    pub pr_number: i64,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default = "default_completed")]
    pub status: String,
    #[serde(default)]
    pub angles: Vec<String>,
    #[serde(default)]
    pub summary_md: String,
    #[serde(default)]
    pub findings_count: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrActiveReviewState {
    #[serde(default)]
    pub draft: Option<ApiPrReviewRecord>,
    #[serde(default)]
    pub pending_reviews: Vec<ApiPrReviewRecord>,
    #[serde(default)]
    pub comments: Vec<ApiPrReviewCommentRecord>,
    #[serde(default)]
    pub latest_prereview: Option<ApiPrPreReviewRun>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrLinkedPushRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub repo_url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub pr_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrGuideEvidence {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrGuideStop {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub hunk: i64,
    #[serde(default)]
    pub line: i64,
    #[serde(default)]
    pub end_line: i64,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub risk: i64,
    #[serde(default = "default_low")]
    pub level: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<ApiPrGuideEvidence>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrGuideFile {
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_code")]
    pub category: String,
    #[serde(default)]
    pub mechanical_reason: String,
    #[serde(default)]
    pub risk: i64,
    #[serde(default = "default_low")]
    pub level: String,
    #[serde(default)]
    pub stops: i64,
    #[serde(default)]
    pub patch_hash: String,
    #[serde(default = "default_unviewed")]
    pub view: String,
    #[serde(default)]
    pub viewed_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrGuideSummary {
    #[serde(default)]
    pub files: i64,
    #[serde(default)]
    pub viewed: i64,
    #[serde(default)]
    pub changed_since_viewed: i64,
    #[serde(default)]
    pub mechanical: i64,
    #[serde(default)]
    pub stops: i64,
    #[serde(default)]
    pub high_risk_stops: i64,
    #[serde(default)]
    pub failing_checks: Vec<String>,
    #[serde(default)]
    pub passing_checks: i64,
    #[serde(default)]
    pub pending_checks: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReviewGuide {
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub stops: Vec<ApiPrGuideStop>,
    #[serde(default)]
    pub files: Vec<ApiPrGuideFile>,
    #[serde(default)]
    pub summary: ApiPrGuideSummary,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrFileViewedResponse {
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_unviewed")]
    pub view: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrDetailEnvelope {
    #[serde(default)]
    pub pr: ApiPrDetail,
    #[serde(default)]
    pub active_review: ApiPrActiveReviewState,
    #[serde(default)]
    pub linked_push_request: Option<ApiPrLinkedPushRequest>,
    #[serde(default)]
    pub guide: Option<ApiPrReviewGuide>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrPreReviewFinding {
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_one")]
    pub line: i64,
    #[serde(default = "default_right")]
    pub side: String,
    #[serde(default)]
    pub angle: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrPreReviewResponse {
    #[serde(default)]
    pub run: ApiPrPreReviewRun,
    #[serde(default)]
    pub review: ApiPrReviewRecord,
    #[serde(default)]
    pub findings: Vec<ApiPrPreReviewFinding>,
    #[serde(default)]
    pub comments: Vec<ApiPrReviewCommentRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrSubmittedGitHubReview {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub commit_id: String,
    #[serde(default)]
    pub submitted_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrSubmitReviewResponse {
    #[serde(default)]
    pub review: ApiPrReviewRecord,
    #[serde(default)]
    pub github_review: ApiPrSubmittedGitHubReview,
    #[serde(default)]
    pub submitted_comments: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrResolveThreadResponse {
    #[serde(default)]
    pub thread_node_id: String,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrFixLoopResponse {
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub linked_push_request_id: Option<String>,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub pr_number: i64,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub failing_checks: i64,
    #[serde(default)]
    pub unresolved_threads: i64,
}

// MARK: - PR Workbench Request Bodies

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrFileViewedBody {
    pub path: String,
    pub patch_hash: String,
    pub viewed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrDraftReviewBody {
    pub event: String,
    pub body: String,
    pub head_sha: String,
    pub base_sha: String,
    pub title: String,
    pub pr_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrAddCommentBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<String>,
    pub path: String,
    pub line: i64,
    pub side: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_line: Option<i64>,
    pub body: String,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrUpdateCommentBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_line: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrSubmitReviewBody {
    pub event: String,
    pub body: String,
    pub commit_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrReplyThreadBody {
    pub in_reply_to_id: i64,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrResolveThreadBody {
    pub thread_node_id: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrMergeBody {
    pub method: String,
    pub expected_head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiPrFixLoopBody {
    pub mode: String,
    pub extra_instructions: String,
}

#[derive(Serialize)]
struct PrPreReviewBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    angles: Option<Vec<String>>,
}

#[derive(Serialize)]
struct PrPromoteSuggestionBody {
    body: String,
}

// MARK: - PR Workbench Service Functions

fn pr_item_path(owner: &str, repo: &str, number: i64, suffix: &str) -> String {
    format!(
        "/api/v1/github/prs/{}/{}/{number}{suffix}",
        percent_encode_component(owner),
        percent_encode_component(repo),
    )
}

/// `GET /api/v1/github/prs[?scope=...&refresh=1]`
#[uniffi::export]
pub async fn api_pr_list_prs(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    scope: String,
    refresh: bool,
) -> Result<ApiWorkbenchPrFeed, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if !scope.is_empty() {
        params.push(("scope", scope));
    }
    if refresh {
        params.push(("refresh", "1".to_string()));
    }
    let path = append_query_params("/api/v1/github/prs", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/github/prs/{owner}/{repo}/{number}`
#[uniffi::export]
pub async fn api_pr_get_detail(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
) -> Result<ApiPrDetailEnvelope, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed`
#[uniffi::export]
pub async fn api_pr_set_file_viewed(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrFileViewedBody,
) -> Result<ApiPrFileViewedResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/viewed");
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log`
#[uniffi::export]
pub async fn api_pr_get_check_log(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    check_id: i64,
) -> Result<ApiPrCheckRunLog, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let suffix = format!("/checks/{check_id}/log");
    let path = pr_item_path(&owner, &repo, number, &suffix);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview`
#[uniffi::export]
pub async fn api_pr_run_prereview(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    angles: Option<Vec<String>>,
) -> Result<ApiPrPreReviewResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/prereview");
    let body = PrPreReviewBody { angles };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/github/prs/{owner}/{repo}/{number}/review`
#[uniffi::export]
pub async fn api_pr_update_draft_review(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrDraftReviewBody,
) -> Result<ApiPrReviewRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/review");
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/comments`
#[uniffi::export]
pub async fn api_pr_add_comment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrAddCommentBody,
) -> Result<ApiPrReviewCommentRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/comments");
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PATCH /api/v1/github/prs/comments/{comment_id}`
#[uniffi::export]
pub async fn api_pr_update_comment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    comment_id: String,
    body: ApiPrUpdateCommentBody,
) -> Result<ApiPrReviewCommentRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/comments/{}",
        percent_encode_component(&comment_id)
    );
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/github/prs/comments/{comment_id}`
#[uniffi::export]
pub async fn api_pr_delete_comment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    comment_id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/comments/{}",
        percent_encode_component(&comment_id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/comments/{comment_id}/promote`
#[uniffi::export]
pub async fn api_pr_promote_suggestion(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    comment_id: String,
    body: String,
) -> Result<ApiPrReviewCommentRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/comments/{}/promote",
        percent_encode_component(&comment_id)
    );
    let payload = PrPromoteSuggestionBody { body };
    client
        .send_json("POST", &path, Some(&payload), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/comments/{comment_id}/dismiss`
#[uniffi::export]
pub async fn api_pr_dismiss_suggestion(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    comment_id: String,
) -> Result<ApiPrReviewCommentRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/comments/{}/dismiss",
        percent_encode_component(&comment_id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/reviews/{review_id}/submit`
#[uniffi::export]
pub async fn api_pr_submit_review(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    review_id: String,
    body: ApiPrSubmitReviewBody,
) -> Result<ApiPrSubmitReviewResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/reviews/{}/submit",
        percent_encode_component(&review_id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/reviews/{review_id}/reject`
#[uniffi::export]
pub async fn api_pr_reject_review(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    review_id: String,
) -> Result<ApiPrReviewRecord, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/github/prs/reviews/{}/reject",
        percent_encode_component(&review_id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/reply`
#[uniffi::export]
pub async fn api_pr_reply_to_thread(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrReplyThreadBody,
) -> Result<ApiPrReviewCommentItem, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/threads/reply");
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve`
#[uniffi::export]
pub async fn api_pr_resolve_thread(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrResolveThreadBody,
) -> Result<ApiPrResolveThreadResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/threads/resolve");
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/merge`
#[uniffi::export]
pub async fn api_pr_merge(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrMergeBody,
) -> Result<ApiPrMergeResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/merge");
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop`
#[uniffi::export]
pub async fn api_pr_launch_fix_loop(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    owner: String,
    repo: String,
    number: i64,
    body: ApiPrFixLoopBody,
) -> Result<ApiPrFixLoopResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = pr_item_path(&owner, &repo, number, "/fix-loop");
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

// MARK: - Recordings DTOs

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingTranscriptSegment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: i64,
    #[serde(default = "default_speaker")]
    pub speaker: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingActionItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub done: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingAttendee {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingCopilotHint {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub citation: String,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub captured_at: String,
    #[serde(default)]
    pub untrusted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingCalendarReminder {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub external_id: String,
    #[serde(default = "default_reminders")]
    pub list_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMeetingRecording {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default = "default_untitled_recording")]
    pub title: String,
    #[serde(default = "default_meeting")]
    pub source_kind: String,
    #[serde(default = "default_ready")]
    pub status: String,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub audio_blob_key: String,
    #[serde(default)]
    pub audio_mime: String,
    #[serde(default)]
    pub audio_size: i64,
    #[serde(default)]
    pub has_system_audio: bool,
    #[serde(default)]
    pub transcript_text: String,
    #[serde(default)]
    pub segments: Vec<ApiRecordingTranscriptSegment>,
    #[serde(default)]
    pub summary_md: String,
    #[serde(default)]
    pub action_items: Vec<ApiRecordingActionItem>,
    #[serde(default)]
    pub notes_md: String,
    #[serde(default)]
    pub copilot_context: Vec<ApiRecordingCopilotHint>,
    #[serde(default)]
    pub attendees: Vec<ApiRecordingAttendee>,
    #[serde(default = "default_none_str")]
    pub diarization_status: String,
    #[serde(default)]
    pub speaker_map: HashMap<String, String>,
    #[serde(default)]
    pub auto_detected: bool,
    #[serde(default)]
    pub knowledge_page_path: String,
    #[serde(default)]
    pub calendar_event_id: Option<String>,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingListResponse {
    #[serde(default)]
    pub recordings: Vec<ApiMeetingRecording>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingSearchHit {
    #[serde(default)]
    pub recording_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub segment: Option<ApiRecordingTranscriptSegment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingSearchResponse {
    #[serde(default)]
    pub hits: Vec<ApiRecordingSearchHit>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRecordingExportKnowledgeResponse {
    #[serde(default)]
    pub recording: ApiMeetingRecording,
    #[serde(default)]
    pub page_id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub created: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiLiveCopilotResult {
    #[serde(default)]
    pub recording_id: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub fresh_hints: Vec<ApiRecordingCopilotHint>,
    #[serde(default)]
    pub hints: Vec<ApiRecordingCopilotHint>,
    #[serde(default)]
    pub captured_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSpeakerClusterInput {
    #[serde(default)]
    pub cluster_label: String,
    #[serde(default)]
    pub embedding: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub save_voiceprint: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSpeakerMatchEntry {
    #[serde(default)]
    pub cluster_label: String,
    #[serde(default)]
    pub speaker_name: String,
    #[serde(default = "default_unmatched")]
    pub source: String,
    #[serde(default)]
    pub similarity: f64,
    #[serde(default)]
    pub voiceprint_id: String,
    #[serde(default)]
    pub enrolled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMatchSpeakersResult {
    #[serde(default)]
    pub recording: ApiMeetingRecording,
    #[serde(default)]
    pub matches: Vec<ApiSpeakerMatchEntry>,
    #[serde(default)]
    pub speaker_map: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiExtractCommitmentsResult {
    #[serde(default)]
    pub recording: ApiMeetingRecording,
    #[serde(default)]
    pub extracted: Vec<ApiRecordingActionItem>,
    #[serde(default)]
    pub added_count: i64,
    #[serde(default)]
    pub reminders_created: Vec<ApiRecordingCalendarReminder>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFuseExportResult {
    #[serde(default)]
    pub recording: ApiMeetingRecording,
    #[serde(default)]
    pub page_id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub reminders_created: Vec<ApiRecordingCalendarReminder>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSpeakerVoiceprint {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub speaker_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub embedding: Vec<f64>,
    #[serde(default = "default_one")]
    pub sample_count: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSpeakerVoiceprintListResponse {
    #[serde(default)]
    pub voiceprints: Vec<ApiSpeakerVoiceprint>,
}

// MARK: - Recordings Request Bodies

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateRecordingBody {
    pub title: String,
    pub source_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    pub has_system_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendar_event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_md: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attendees: Option<Vec<ApiRecordingAttendee>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_detected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diarization_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateRecordingBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_md: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_items: Option<Vec<ApiRecordingActionItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker_map: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFetchCopilotContextBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiMatchSpeakersBody {
    pub clusters: Vec<ApiSpeakerClusterInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attendee_hints: Option<Vec<ApiRecordingAttendee>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiFuseExportBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub sync_reminders: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpsertVoiceprintBody {
    pub speaker_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub embedding: Vec<f64>,
}

#[derive(Serialize)]
struct AppendRecordingSegmentsBody {
    segments: Vec<ApiRecordingTranscriptSegment>,
    replace: bool,
}

#[derive(Serialize)]
struct ExportRecordingKnowledgeBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

#[derive(Serialize)]
struct UpsertRecordingNotesBody {
    notes_md: String,
    append: bool,
}

#[derive(Serialize)]
struct ExtractCommitmentsBody {
    create_reminders: bool,
}

// MARK: - Recordings Service Functions

/// `GET /api/v1/recordings[?space_id=...&source_kind=...&q=...&limit=...]`
#[uniffi::export]
pub async fn api_recordings_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    space_id: Option<String>,
    source_kind: Option<String>,
    query: Option<String>,
    limit: Option<i64>,
) -> Result<ApiRecordingListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(s) = space_id.filter(|v| !v.is_empty()) {
        params.push(("space_id", s));
    }
    if let Some(k) = source_kind.filter(|v| !v.is_empty()) {
        params.push(("source_kind", k));
    }
    if let Some(q) = query.filter(|v| !v.is_empty()) {
        params.push(("q", q));
    }
    if let Some(l) = limit {
        params.push(("limit", l.to_string()));
    }
    let path = append_query_params("/api/v1/recordings", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/recordings`
#[uniffi::export]
pub async fn api_recordings_create(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateRecordingBody,
) -> Result<ApiMeetingRecording, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/recordings",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/recordings/{id}`
#[uniffi::export]
pub async fn api_recordings_get(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiMeetingRecording, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/recordings/{}", percent_encode_component(&id));
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `PATCH /api/v1/recordings/{id}`
#[uniffi::export]
pub async fn api_recordings_update(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateRecordingBody,
) -> Result<ApiMeetingRecording, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/recordings/{}", percent_encode_component(&id));
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/recordings/{id}`
#[uniffi::export]
pub async fn api_recordings_delete(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/recordings/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/{id}/segments`
#[uniffi::export]
pub async fn api_recordings_append_segments(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    segments: Vec<ApiRecordingTranscriptSegment>,
    replace: bool,
) -> Result<ApiMeetingRecording, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/segments",
        percent_encode_component(&id)
    );
    let body = AppendRecordingSegmentsBody { segments, replace };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/recordings/search?q=...[&limit=...]`
#[uniffi::export]
pub async fn api_recordings_search(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    query: String,
    limit: Option<i64>,
) -> Result<ApiRecordingSearchResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("q", query)];
    if let Some(l) = limit {
        params.push(("limit", l.to_string()));
    }
    let path = append_query_params("/api/v1/recordings/search", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/recordings/{id}/export-knowledge`
#[uniffi::export]
pub async fn api_recordings_export_to_knowledge(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    folder: Option<String>,
) -> Result<ApiRecordingExportKnowledgeResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/export-knowledge",
        percent_encode_component(&id)
    );
    let body = ExportRecordingKnowledgeBody { folder };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PATCH /api/v1/recordings/{id}/notes`
#[uniffi::export]
pub async fn api_recordings_upsert_notes(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    notes_md: String,
    append: bool,
) -> Result<ApiMeetingRecording, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/recordings/{}/notes", percent_encode_component(&id));
    let body = UpsertRecordingNotesBody { notes_md, append };
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/{id}/copilot-context`
#[uniffi::export]
pub async fn api_recordings_fetch_copilot_context(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiFetchCopilotContextBody,
) -> Result<ApiLiveCopilotResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/copilot-context",
        percent_encode_component(&id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/{id}/match-speakers`
#[uniffi::export]
pub async fn api_recordings_match_speakers(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiMatchSpeakersBody,
) -> Result<ApiMatchSpeakersResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/match-speakers",
        percent_encode_component(&id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/{id}/extract-commitments`
#[uniffi::export]
pub async fn api_recordings_extract_commitments(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    create_reminders: bool,
) -> Result<ApiExtractCommitmentsResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/extract-commitments",
        percent_encode_component(&id)
    );
    let body = ExtractCommitmentsBody { create_reminders };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/{id}/fuse-export`
#[uniffi::export]
pub async fn api_recordings_fuse_export(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiFuseExportBody,
) -> Result<ApiFuseExportResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/{}/fuse-export",
        percent_encode_component(&id)
    );
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/recordings/voiceprints`
#[uniffi::export]
pub async fn api_recordings_list_voiceprints(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiSpeakerVoiceprintListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/recordings/voiceprints", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/recordings/voiceprints`
#[uniffi::export]
pub async fn api_recordings_upsert_voiceprint(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiUpsertVoiceprintBody,
) -> Result<ApiSpeakerVoiceprint, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/recordings/voiceprints",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `DELETE /api/v1/recordings/voiceprints/{id}`
#[uniffi::export]
pub async fn api_recordings_delete_voiceprint(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/recordings/voiceprints/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                },
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn block_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok".to_string(),
            }),
        }
    }

    #[test]
    fn pr_list_and_detail_encode_query_and_paths() {
        let fake = FakeTransport::new(
            200,
            br#"{"configured":true,"viewer_login":"liam","items":[{"id":"1","number":42,"title":"Fix"}]}"#,
        );
        let feed = block_ready(api_pr_list_prs(
            test_config(),
            fake.clone(),
            "review_requested".to_string(),
            true,
        ))
        .expect("ok");
        assert!(feed.configured);
        assert_eq!(feed.scope, "all");
        assert_eq!(feed.items.len(), 1);
        assert_eq!(feed.items[0].state, "open");
        assert_eq!(feed.items[0].ci_state, "unknown");
        let req = fake.captured();
        assert_eq!(req.method, "GET");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/github/prs?scope=review_requested&refresh=1"
        );

        let fake_detail = FakeTransport::new(
            200,
            br#"{"pr":{"owner":"acme","repo":"app","number":42},"active_review":{}}"#,
        );
        let env = block_ready(api_pr_get_detail(
            test_config(),
            fake_detail.clone(),
            "acme".to_string(),
            "my repo".to_string(),
            42,
        ))
        .expect("ok");
        assert_eq!(env.pr.number, 42);
        assert_eq!(env.pr.ci.state, "none");
        assert_eq!(
            fake_detail.captured().url,
            "http://127.0.0.1:8080/api/v1/github/prs/acme/my%20repo/42"
        );
    }

    #[test]
    fn pr_mutations_use_expected_methods_paths_and_bodies() {
        let fake_viewed = FakeTransport::new(200, br#"{"path":"src/lib.rs","view":"viewed"}"#);
        let viewed = block_ready(api_pr_set_file_viewed(
            test_config(),
            fake_viewed.clone(),
            "acme".to_string(),
            "app".to_string(),
            7,
            ApiPrFileViewedBody {
                path: "src/lib.rs".to_string(),
                patch_hash: "abc".to_string(),
                viewed: true,
            },
        ))
        .expect("ok");
        assert_eq!(viewed.view, "viewed");
        let req = fake_viewed.captured();
        assert_eq!(req.method, "PUT");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/github/prs/acme/app/7/viewed"
        );

        let fake_log = FakeTransport::new(200, br#"{"check_run_id":99,"log":"ok"}"#);
        let log = block_ready(api_pr_get_check_log(
            test_config(),
            fake_log.clone(),
            "acme".to_string(),
            "app".to_string(),
            7,
            99,
        ))
        .expect("ok");
        assert_eq!(log.source, "check_run_output");
        assert_eq!(
            fake_log.captured().url,
            "http://127.0.0.1:8080/api/v1/github/prs/acme/app/7/checks/99/log"
        );

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_pr_delete_comment(
            test_config(),
            fake_del.clone(),
            "c/1".to_string(),
        ))
        .expect("ok");
        let del_req = fake_del.captured();
        assert_eq!(del_req.method, "DELETE");
        assert_eq!(
            del_req.url,
            "http://127.0.0.1:8080/api/v1/github/prs/comments/c%2F1"
        );

        let fake_merge = FakeTransport::new(
            200,
            br#"{"merged":true,"sha":"deadbeef","message":"Merged","method":"squash"}"#,
        );
        let merged = block_ready(api_pr_merge(
            test_config(),
            fake_merge.clone(),
            "acme".to_string(),
            "app".to_string(),
            7,
            ApiPrMergeBody {
                method: "squash".to_string(),
                expected_head_sha: "abc123".to_string(),
            },
        ))
        .expect("ok");
        assert!(merged.merged);
        let merge_req = fake_merge.captured();
        assert_eq!(merge_req.method, "POST");
        assert_eq!(
            merge_req.url,
            "http://127.0.0.1:8080/api/v1/github/prs/acme/app/7/merge"
        );
        assert_eq!(
            String::from_utf8(merge_req.body.expect("body")).expect("utf8"),
            r#"{"method":"squash","expected_head_sha":"abc123"}"#
        );
    }

    #[test]
    fn recordings_list_search_and_crud() {
        let fake_list = FakeTransport::new(
            200,
            br#"{"recordings":[{"id":"r1","title":"Standup","duration_ms":60000}]}"#,
        );
        let list = block_ready(api_recordings_list(
            test_config(),
            fake_list.clone(),
            Some("sp-1".to_string()),
            Some("meeting".to_string()),
            Some("hello world".to_string()),
            Some(20),
        ))
        .expect("ok");
        assert_eq!(list.recordings.len(), 1);
        assert_eq!(list.recordings[0].status, "ready");
        assert_eq!(list.recordings[0].diarization_status, "none");
        let req = fake_list.captured();
        assert_eq!(req.method, "GET");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/recordings?space_id=sp-1&source_kind=meeting&q=hello%20world&limit=20"
        );

        let fake_search = FakeTransport::new(
            200,
            br#"{"hits":[{"recording_id":"r1","title":"Standup","snippet":"ship it"}]}"#,
        );
        let hits = block_ready(api_recordings_search(
            test_config(),
            fake_search.clone(),
            "ship it".to_string(),
            Some(5),
        ))
        .expect("ok");
        assert_eq!(hits.hits.len(), 1);
        assert_eq!(
            fake_search.captured().url,
            "http://127.0.0.1:8080/api/v1/recordings/search?q=ship%20it&limit=5"
        );

        let fake_notes = FakeTransport::new(200, br#"{"id":"r1","notes_md":"- item"}"#);
        let rec = block_ready(api_recordings_upsert_notes(
            test_config(),
            fake_notes.clone(),
            "rec/1".to_string(),
            "- item".to_string(),
            true,
        ))
        .expect("ok");
        assert_eq!(rec.notes_md, "- item");
        let notes_req = fake_notes.captured();
        assert_eq!(notes_req.method, "PATCH");
        assert_eq!(
            notes_req.url,
            "http://127.0.0.1:8080/api/v1/recordings/rec%2F1/notes"
        );
        assert_eq!(
            String::from_utf8(notes_req.body.expect("body")).expect("utf8"),
            r#"{"notes_md":"- item","append":true}"#
        );
    }

    #[test]
    fn recordings_voiceprints_and_commitments() {
        let fake_vp = FakeTransport::new(
            200,
            br#"{"id":"vp1","speaker_name":"Alice","embedding":[0.1,0.2]}"#,
        );
        let vp = block_ready(api_recordings_upsert_voiceprint(
            test_config(),
            fake_vp.clone(),
            ApiUpsertVoiceprintBody {
                speaker_name: "Alice".to_string(),
                email: Some("alice@example.com".to_string()),
                embedding: vec![0.1, 0.2],
            },
        ))
        .expect("ok");
        assert_eq!(vp.sample_count, 1);
        assert_eq!(fake_vp.captured().method, "POST");
        assert_eq!(
            fake_vp.captured().url,
            "http://127.0.0.1:8080/api/v1/recordings/voiceprints"
        );

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_recordings_delete_voiceprint(
            test_config(),
            fake_del.clone(),
            "vp1".to_string(),
        ))
        .expect("ok");
        assert_eq!(fake_del.captured().method, "DELETE");
        assert_eq!(
            fake_del.captured().url,
            "http://127.0.0.1:8080/api/v1/recordings/voiceprints/vp1"
        );

        let fake_commit = FakeTransport::new(
            200,
            br#"{"recording":{"id":"r1"},"added_count":1,"reminders_created":[{"id":"rem1","title":"Follow up"}]}"#,
        );
        let res = block_ready(api_recordings_extract_commitments(
            test_config(),
            fake_commit.clone(),
            "r1".to_string(),
            true,
        ))
        .expect("ok");
        assert_eq!(res.added_count, 1);
        assert_eq!(res.reminders_created.len(), 1);
        assert_eq!(res.reminders_created[0].list_name, "Reminders");
        assert_eq!(
            fake_commit.captured().url,
            "http://127.0.0.1:8080/api/v1/recordings/r1/extract-commitments"
        );
    }
}
