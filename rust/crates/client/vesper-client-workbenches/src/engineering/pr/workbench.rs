//! Portable PR Workbench queue filtering, URL routing, inline annotations, metadata, and nav IDs
//! (`PRWorkbenchLogic.swift`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::url_util::parse_url;
fn sh_nav_parse_rfc3339(input: String) -> Option<f64> {
    vesper_client_foundation::parse_rfc3339(&input)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrScopeMeta {
    pub label: String,
    pub short_label: String,
    pub icon: String,
    pub api_scope: String,
}

pub type ScopeMeta = EnPrScopeMeta;

pub fn scope_meta(scope: &str) -> ScopeMeta {
    match scope {
        "review_requested" => ScopeMeta {
            label: "Review Requested".to_string(),
            short_label: "To Review".to_string(),
            icon: "eye".to_string(),
            api_scope: "review_requested".to_string(),
        },
        "authored" => ScopeMeta {
            label: "Authored".to_string(),
            short_label: "Authored".to_string(),
            icon: "person".to_string(),
            api_scope: "authored".to_string(),
        },
        "failing_ci" => ScopeMeta {
            label: "Failing CI".to_string(),
            short_label: "Failing CI".to_string(),
            icon: "xmark.octagon".to_string(),
            api_scope: "all".to_string(),
        },
        _ => ScopeMeta {
            label: "All Open".to_string(),
            short_label: "All".to_string(),
            icon: "tray.full".to_string(),
            api_scope: "all".to_string(),
        },
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterItemInput {
    pub index: usize,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub head_ref: String,
    #[serde(default)]
    pub number: i64,
    #[serde(default)]
    pub ci_state: String,
    #[serde(default)]
    pub authored: bool,
    #[serde(default)]
    pub review_requested: bool,
    #[serde(default)]
    pub local_review_status: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Filters and deterministically sorts PR queue items by scope and search query.
/// Returns the original indices of matching items in sorted order.
pub fn filter_and_sort(items: &[FilterItemInput], scope: &str, search: &str) -> Vec<usize> {
    let needle = search.trim().to_lowercase();
    let mut matched: Vec<&FilterItemInput> = items
        .iter()
        .filter(|item| {
            let scope_ok = match scope {
                "review_requested" => item.review_requested,
                "authored" => item.authored,
                "failing_ci" => item.ci_state.to_lowercase() == "failing",
                _ => true,
            };
            if !scope_ok {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            let num_tag = format!("#{}", item.number);
            item.title.to_lowercase().contains(&needle)
                || item.repository.to_lowercase().contains(&needle)
                || item.author_login.to_lowercase().contains(&needle)
                || item.head_ref.to_lowercase().contains(&needle)
                || num_tag.contains(&needle)
        })
        .collect();

    matched.sort_by(|a, b| {
        let pa: u8 = if a.local_review_status == "pending_approval" {
            0
        } else {
            1
        };
        let pb: u8 = if b.local_review_status == "pending_approval" {
            0
        } else {
            1
        };
        if pa != pb {
            return pa.cmp(&pb);
        }

        let ta = sh_nav_parse_rfc3339(a.updated_at.clone()).unwrap_or(0.0);
        let tb = sh_nav_parse_rfc3339(b.updated_at.clone()).unwrap_or(0.0);
        if ta != tb {
            return tb.total_cmp(&ta);
        }
        a.id.cmp(&b.id)
    });

    matched.into_iter().map(|item| item.index).collect()
}

/// Parses `"owner/repo"` or a GitHub HTTPS/SSH repository URL into `(owner, repo)`.
pub fn parse_repo_owner_and_name(repository: &str) -> Option<(String, String)> {
    let mut cleaned = repository.trim();
    if cleaned.is_empty() {
        return None;
    }

    if let Some(rest) = cleaned.strip_prefix("https://github.com/") {
        cleaned = rest;
    } else if let Some(rest) = cleaned.strip_prefix("http://github.com/") {
        cleaned = rest;
    } else if let Some(rest) = cleaned.strip_prefix("git@github.com:") {
        cleaned = rest;
    }

    cleaned = cleaned.trim_end_matches('/');
    if let Some(rest) = cleaned.strip_suffix(".git") {
        cleaned = rest;
    }
    if let Some(hash) = cleaned.find('#') {
        cleaned = cleaned.get(..hash)?;
    }

    let mut parts = cleaned.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

/// Canonical native route path for one pull request (`/prs/:owner/:repo/:number`).
pub fn pr_route_path(owner: &str, repo: &str, number: i64) -> String {
    format!("/prs/{owner}/{repo}/{number}")
}

/// Converts a GitHub pull request web URL into its native PR Review Workbench path.
pub fn workbench_path_from_github_url(raw_url: &str) -> Option<String> {
    let parsed = parse_url(raw_url)?;
    let host = parsed.host.to_ascii_lowercase();
    if host != "github.com" && host != "www.github.com" {
        return None;
    }
    let mut parts = parsed.path.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    let segment = parts.next()?;
    let num_str = parts.next()?;
    if !segment.eq_ignore_ascii_case("pull") {
        return None;
    }
    let num: i64 = num_str.parse().ok()?;
    if num <= 0 {
        return None;
    }
    Some(pr_route_path(owner, repo, num))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrExternalLinkDecision {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub type ExternalLinkDecision = EnPrExternalLinkDecision;

/// Resolves where an external `http(s)` URL should open based on user preferences and modifiers.
pub fn resolve_external_url(
    raw_url: &str,
    open_prs_in_workbench: bool,
    open_links_in_browser: bool,
    option_held: bool,
) -> ExternalLinkDecision {
    if option_held {
        return ExternalLinkDecision {
            kind: "system_browser".to_string(),
            path: None,
        };
    }
    if open_prs_in_workbench && let Some(pr_path) = workbench_path_from_github_url(raw_url) {
        return ExternalLinkDecision {
            kind: "pr_workbench".to_string(),
            path: Some(pr_path),
        };
    }
    if open_links_in_browser {
        return ExternalLinkDecision {
            kind: "vesper_browser".to_string(),
            path: None,
        };
    }
    ExternalLinkDecision {
        kind: "system_browser".to_string(),
        path: None,
    }
}

pub fn normalize_path(path: &str) -> String {
    let mut out = path.trim();
    while let Some(rest) = out.strip_prefix("./") {
        out = rest;
    }
    out = out.trim_start_matches('/');
    out.to_string()
}

pub fn normalized_side(side: &str) -> &'static str {
    if side.eq_ignore_ascii_case("LEFT") {
        "LEFT"
    } else {
        "RIGHT"
    }
}

/// Filters indices of suggestions, draft comments, and threads matching a specific diff side.
pub fn filter_bucket_side(
    side: &str,
    suggestion_sides: &[String],
    draft_sides: &[String],
    thread_sides: &[String],
) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let target = normalized_side(side);
    let filter_vec = |sides: &[String]| -> Vec<usize> {
        sides
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                let norm = if s.is_empty() {
                    "RIGHT"
                } else if s.eq_ignore_ascii_case("LEFT") {
                    "LEFT"
                } else {
                    "RIGHT"
                };
                (norm == target).then_some(idx)
            })
            .collect()
    };
    (
        filter_vec(suggestion_sides),
        filter_vec(draft_sides),
        filter_vec(thread_sides),
    )
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationCommentInput {
    pub index: usize,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: i64,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationThreadInput {
    pub index: usize,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: i64,
    #[serde(default)]
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineBucketOutput {
    pub line: i64,
    pub suggestion_indices: Vec<usize>,
    pub draft_indices: Vec<usize>,
    pub thread_indices: Vec<usize>,
}

/// Groups AI pre-review suggestions, draft/promoted comments, and GitHub threads by line number.
pub fn inline_annotations(
    path: &str,
    draft_comments: &[AnnotationCommentInput],
    gh_threads: &[AnnotationThreadInput],
) -> Vec<LineBucketOutput> {
    let target = normalize_path(path);

    struct RawBucket {
        suggestions: Vec<(i64, String, usize)>,
        drafts: Vec<usize>,
        threads: Vec<usize>,
    }

    let mut buckets: BTreeMap<i64, RawBucket> = BTreeMap::new();

    for comment in draft_comments {
        if normalize_path(&comment.path) != target {
            continue;
        }
        let status = comment.status.to_lowercase();
        if status == "dismissed" {
            continue;
        }
        let line = comment.line.max(1);
        let entry = buckets.entry(line).or_insert_with(|| RawBucket {
            suggestions: Vec::new(),
            drafts: Vec::new(),
            threads: Vec::new(),
        });
        if status == "suggested" {
            let rank = severity_meta(&comment.severity).rank;
            entry
                .suggestions
                .push((rank, comment.id.clone(), comment.index));
        } else {
            entry.drafts.push(comment.index);
        }
    }

    for thread in gh_threads {
        if normalize_path(&thread.path) != target {
            continue;
        }
        let line = thread.line.max(1);
        let entry = buckets.entry(line).or_insert_with(|| RawBucket {
            suggestions: Vec::new(),
            drafts: Vec::new(),
            threads: Vec::new(),
        });
        entry.threads.push(thread.index);
    }

    buckets
        .into_iter()
        .map(|(line, mut raw)| {
            if raw.suggestions.len() > 1 {
                raw.suggestions.sort_by(|a, b| {
                    if a.0 != b.0 {
                        a.0.cmp(&b.0)
                    } else {
                        a.1.cmp(&b.1)
                    }
                });
            }
            LineBucketOutput {
                line,
                suggestion_indices: raw.suggestions.into_iter().map(|(_, _, idx)| idx).collect(),
                draft_indices: raw.drafts,
                thread_indices: raw.threads,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAnnotationCounts {
    pub suggestions: usize,
    pub drafts: usize,
    pub unresolved_threads: usize,
}

/// Counts suggestions, active draft/promoted comments, and unresolved GitHub threads for one file.
pub fn file_annotation_counts(
    path: &str,
    comments: &[AnnotationCommentInput],
    threads: &[AnnotationThreadInput],
) -> FileAnnotationCounts {
    let target = normalize_path(path);
    let mut suggestions = 0usize;
    let mut drafts = 0usize;
    for c in comments {
        if normalize_path(&c.path) != target {
            continue;
        }
        match c.status.to_lowercase().as_str() {
            "suggested" => suggestions += 1,
            "draft" | "promoted" => drafts += 1,
            _ => {}
        }
    }
    let unresolved_threads = threads
        .iter()
        .filter(|t| normalize_path(&t.path) == target && !t.resolved)
        .count();
    FileAnnotationCounts {
        suggestions,
        drafts,
        unresolved_threads,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrAngleMeta {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub symbol: String,
    pub tone: String,
}

pub type AngleMeta = EnPrAngleMeta;

fn capitalize_words(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut start_of_word = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if start_of_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                start_of_word = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            start_of_word = true;
        }
    }
    out
}

pub fn angle_meta(angle: &str) -> AngleMeta {
    let cleaned = angle.trim();
    match cleaned.to_lowercase().as_str() {
        "correctness" => AngleMeta {
            id: "correctness".to_string(),
            label: "Correctness".to_string(),
            short_label: "Correctness".to_string(),
            symbol: "checkmark.seal".to_string(),
            tone: "review".to_string(),
        },
        "security" => AngleMeta {
            id: "security".to_string(),
            label: "Security".to_string(),
            short_label: "Security".to_string(),
            symbol: "lock.shield".to_string(),
            tone: "blocked".to_string(),
        },
        "migrations_perf" => AngleMeta {
            id: "migrations_perf".to_string(),
            label: "Migrations & Perf".to_string(),
            short_label: "Migrations/Perf".to_string(),
            symbol: "gauge.with.dots.needle.67percent".to_string(),
            tone: "human".to_string(),
        },
        "tests" => AngleMeta {
            id: "tests".to_string(),
            label: "Tests".to_string(),
            short_label: "Tests".to_string(),
            symbol: "testtube.2".to_string(),
            tone: "done".to_string(),
        },
        _ => {
            let label = if cleaned.is_empty() {
                "General".to_string()
            } else {
                capitalize_words(&cleaned.replace('_', " "))
            };
            AngleMeta {
                id: cleaned.to_lowercase(),
                label: label.clone(),
                short_label: label,
                symbol: "sparkles".to_string(),
                tone: "neutral".to_string(),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrSeverityMeta {
    pub id: String,
    pub label: String,
    pub symbol: String,
    pub tone: String,
    pub rank: i64,
}

pub type SeverityMeta = EnPrSeverityMeta;

pub fn severity_meta(severity: &str) -> SeverityMeta {
    match severity.trim().to_lowercase().as_str() {
        "blocker" => SeverityMeta {
            id: "blocker".to_string(),
            label: "Blocker".to_string(),
            symbol: "exclamationmark.octagon.fill".to_string(),
            tone: "blocked".to_string(),
            rank: 0,
        },
        "warning" => SeverityMeta {
            id: "warning".to_string(),
            label: "Warning".to_string(),
            symbol: "exclamationmark.triangle.fill".to_string(),
            tone: "human".to_string(),
            rank: 1,
        },
        "suggestion" => SeverityMeta {
            id: "suggestion".to_string(),
            label: "Suggestion".to_string(),
            symbol: "lightbulb.fill".to_string(),
            tone: "review".to_string(),
            rank: 2,
        },
        "nit" => SeverityMeta {
            id: "nit".to_string(),
            label: "Nit".to_string(),
            symbol: "sparkles".to_string(),
            tone: "neutral".to_string(),
            rank: 3,
        },
        _ => SeverityMeta {
            id: severity.to_lowercase(),
            label: "Note".to_string(),
            symbol: "info.circle".to_string(),
            tone: "neutral".to_string(),
            rank: 4,
        },
    }
}

pub fn is_check_failure(conclusion: &str) -> bool {
    matches!(
        conclusion.trim().to_lowercase().as_str(),
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

pub fn ci_tone(state: &str) -> &'static str {
    match state.trim().to_lowercase().as_str() {
        "passing" | "success" => "done",
        "failing" | "failure" | "error" => "blocked",
        "pending" | "in_progress" | "queued" => "human",
        _ => "neutral",
    }
}

pub fn review_event_label(event: &str) -> &'static str {
    match event.trim().to_uppercase().as_str() {
        "APPROVE" => "Approve",
        "REQUEST_CHANGES" => "Request Changes",
        _ => "Comment",
    }
}

pub fn pr_nav_id(owner: &str, repo: &str, number: i64) -> String {
    format!("pr:{owner}/{repo}#{number}")
}

pub fn file_nav_id(path: &str) -> String {
    format!("file:{path}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrNavActivateDecision {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
}

pub type NavActivateDecision = EnPrNavActivateDecision;

pub fn parse_nav_activate(item_id: &str) -> Option<NavActivateDecision> {
    if item_id == "pr:back" {
        return Some(NavActivateDecision {
            kind: "back_to_queue".to_string(),
            path: None,
            owner: None,
            repo: None,
            number: None,
        });
    }
    if let Some(path) = item_id.strip_prefix("file:") {
        return Some(NavActivateDecision {
            kind: "select_file".to_string(),
            path: Some(path.to_string()),
            owner: None,
            repo: None,
            number: None,
        });
    }
    if let Some(raw) = item_id.strip_prefix("pr:") {
        let hash = raw.rfind('#')?;
        let repo_part = raw.get(..hash)?;
        let num_part = raw.get(hash + 1..)?;
        let number: i64 = num_part.parse().ok()?;
        let (owner, repo) = parse_repo_owner_and_name(repo_part)?;
        return Some(NavActivateDecision {
            kind: "open_pr".to_string(),
            path: None,
            owner: Some(owner),
            repo: Some(repo),
            number: Some(number),
        });
    }
    None
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, uniffi::Record)]
pub struct EnPrFilterItemInput {
    pub index: i64,
    pub id: String,
    pub title: String,
    pub repository: String,
    pub author_login: String,
    pub head_ref: String,
    pub number: i64,
    pub ci_state: String,
    pub authored: bool,
    pub review_requested: bool,
    pub local_review_status: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrOwnerRepo {
    pub owner: String,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrBucketSideIndices {
    pub suggestion_indices: Vec<i64>,
    pub draft_indices: Vec<i64>,
    pub thread_indices: Vec<i64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EnPrAnnotationCommentInput {
    pub index: i64,
    pub id: String,
    pub path: String,
    pub line: i64,
    pub severity: String,
    pub status: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EnPrAnnotationThreadInput {
    pub index: i64,
    pub path: String,
    pub line: i64,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrLineBucket {
    pub line: i64,
    pub suggestion_indices: Vec<i64>,
    pub draft_indices: Vec<i64>,
    pub thread_indices: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrFileAnnotationCounts {
    pub suggestions: i64,
    pub drafts: i64,
    pub unresolved_threads: i64,
}

#[uniffi::export]
pub fn en_pr_wb_scope_meta(scope: String) -> EnPrScopeMeta {
    scope_meta(&scope)
}

#[uniffi::export]
pub fn en_pr_wb_filter_bucket_side(
    side: String,
    suggestion_sides: Vec<String>,
    draft_sides: Vec<String>,
    thread_sides: Vec<String>,
) -> EnPrBucketSideIndices {
    let (s, d, t) = filter_bucket_side(&side, &suggestion_sides, &draft_sides, &thread_sides);
    EnPrBucketSideIndices {
        suggestion_indices: s.into_iter().map(|i| i as i64).collect(),
        draft_indices: d.into_iter().map(|i| i as i64).collect(),
        thread_indices: t.into_iter().map(|i| i as i64).collect(),
    }
}

#[uniffi::export]
pub fn en_pr_wb_filter_and_sort(
    items: Vec<EnPrFilterItemInput>,
    scope: String,
    search: String,
) -> Vec<i64> {
    let inputs: Vec<FilterItemInput> = items
        .into_iter()
        .map(|it| FilterItemInput {
            index: it.index.max(0) as usize,
            id: it.id,
            title: it.title,
            repository: it.repository,
            author_login: it.author_login,
            head_ref: it.head_ref,
            number: it.number,
            ci_state: it.ci_state,
            authored: it.authored,
            review_requested: it.review_requested,
            local_review_status: it.local_review_status,
            updated_at: it.updated_at,
        })
        .collect();
    filter_and_sort(&inputs, &scope, &search)
        .into_iter()
        .map(|i| i as i64)
        .collect()
}

#[uniffi::export]
pub fn en_pr_wb_parse_repo_owner_and_name(repository: String) -> Option<EnPrOwnerRepo> {
    parse_repo_owner_and_name(&repository).map(|(owner, repo)| EnPrOwnerRepo { owner, repo })
}

#[uniffi::export]
pub fn en_pr_wb_pr_route_path(owner: String, repo: String, number: i64) -> String {
    pr_route_path(&owner, &repo, number)
}

#[uniffi::export]
pub fn en_pr_wb_path_from_github_url(url: String) -> Option<String> {
    workbench_path_from_github_url(&url)
}

#[uniffi::export]
pub fn en_pr_wb_resolve_external_url(
    url: String,
    open_prs_in_workbench: bool,
    open_links_in_browser: bool,
    option_held: bool,
) -> EnPrExternalLinkDecision {
    resolve_external_url(
        &url,
        open_prs_in_workbench,
        open_links_in_browser,
        option_held,
    )
}

#[uniffi::export]
pub fn en_pr_wb_inline_annotations(
    path: String,
    draft_comments: Vec<EnPrAnnotationCommentInput>,
    gh_threads: Vec<EnPrAnnotationThreadInput>,
) -> Vec<EnPrLineBucket> {
    let comments: Vec<AnnotationCommentInput> = draft_comments
        .into_iter()
        .map(|c| AnnotationCommentInput {
            index: c.index.max(0) as usize,
            id: c.id,
            path: c.path,
            line: c.line,
            severity: c.severity,
            status: c.status,
        })
        .collect();
    let threads: Vec<AnnotationThreadInput> = gh_threads
        .into_iter()
        .map(|t| AnnotationThreadInput {
            index: t.index.max(0) as usize,
            path: t.path,
            line: t.line,
            resolved: t.resolved,
        })
        .collect();
    inline_annotations(&path, &comments, &threads)
        .into_iter()
        .map(|b| EnPrLineBucket {
            line: b.line,
            suggestion_indices: b.suggestion_indices.into_iter().map(|i| i as i64).collect(),
            draft_indices: b.draft_indices.into_iter().map(|i| i as i64).collect(),
            thread_indices: b.thread_indices.into_iter().map(|i| i as i64).collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn en_pr_wb_file_annotation_counts(
    path: String,
    comments: Vec<EnPrAnnotationCommentInput>,
    threads: Vec<EnPrAnnotationThreadInput>,
) -> EnPrFileAnnotationCounts {
    let c_in: Vec<AnnotationCommentInput> = comments
        .into_iter()
        .map(|c| AnnotationCommentInput {
            index: c.index.max(0) as usize,
            id: c.id,
            path: c.path,
            line: c.line,
            severity: c.severity,
            status: c.status,
        })
        .collect();
    let t_in: Vec<AnnotationThreadInput> = threads
        .into_iter()
        .map(|t| AnnotationThreadInput {
            index: t.index.max(0) as usize,
            path: t.path,
            line: t.line,
            resolved: t.resolved,
        })
        .collect();
    let out = file_annotation_counts(&path, &c_in, &t_in);
    EnPrFileAnnotationCounts {
        suggestions: out.suggestions as i64,
        drafts: out.drafts as i64,
        unresolved_threads: out.unresolved_threads as i64,
    }
}

#[uniffi::export]
pub fn en_pr_wb_angle_meta(angle: String) -> EnPrAngleMeta {
    angle_meta(&angle)
}

#[uniffi::export]
pub fn en_pr_wb_severity_meta(severity: String) -> EnPrSeverityMeta {
    severity_meta(&severity)
}

#[uniffi::export]
pub fn en_pr_wb_is_check_failure(conclusion: String) -> bool {
    is_check_failure(&conclusion)
}

#[uniffi::export]
pub fn en_pr_wb_ci_tone(state: String) -> String {
    ci_tone(&state).to_string()
}

#[uniffi::export]
pub fn en_pr_wb_review_event_label(event: String) -> String {
    review_event_label(&event).to_string()
}

#[uniffi::export]
pub fn en_pr_wb_pr_nav_id(owner: String, repo: String, number: i64) -> String {
    pr_nav_id(&owner, &repo, number)
}

#[uniffi::export]
pub fn en_pr_wb_file_nav_id(path: String) -> String {
    file_nav_id(&path)
}

#[uniffi::export]
pub fn en_pr_wb_parse_nav_activate(item_id: String) -> Option<EnPrNavActivateDecision> {
    parse_nav_activate(&item_id)
}

// --- Wire structs & dispatcher ---

#[derive(Deserialize)]
struct ScopeReq {
    scope: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterAndSortReq {
    items: Vec<FilterItemInput>,
    scope: String,
    #[serde(default)]
    search: String,
}

#[derive(Serialize)]
struct IndicesResp {
    indices: Vec<usize>,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Serialize)]
struct OwnerRepoResp {
    owner: Option<String>,
    repo: Option<String>,
}

#[derive(Deserialize)]
struct PrRouteReq {
    owner: String,
    repo: String,
    number: i64,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveUrlReq {
    url: String,
    open_prs_in_workbench: bool,
    open_links_in_browser: bool,
    #[serde(default)]
    option_held: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterBucketSideReq {
    side: String,
    #[serde(default)]
    suggestion_sides: Vec<String>,
    #[serde(default)]
    draft_sides: Vec<String>,
    #[serde(default)]
    thread_sides: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FilterBucketSideResp {
    suggestion_indices: Vec<usize>,
    draft_indices: Vec<usize>,
    thread_indices: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineAnnotationsReq {
    path: String,
    #[serde(default)]
    draft_comments: Vec<AnnotationCommentInput>,
    #[serde(default)]
    gh_threads: Vec<AnnotationThreadInput>,
}

#[derive(Serialize)]
struct InlineAnnotationsResp {
    buckets: Vec<LineBucketOutput>,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
struct NavActivateResp {
    action: Option<NavActivateDecision>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "workbench.scope_meta" => {
            let req: ScopeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&scope_meta(&req.scope)).map_err(|e| e.to_string())
        }
        "workbench.filter_and_sort" => {
            let req: FilterAndSortReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let indices = filter_and_sort(&req.items, &req.scope, &req.search);
            serde_json::to_string(&IndicesResp { indices }).map_err(|e| e.to_string())
        }
        "workbench.parse_repo_owner_and_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let resp = match parse_repo_owner_and_name(&req.value) {
                Some((owner, repo)) => OwnerRepoResp {
                    owner: Some(owner),
                    repo: Some(repo),
                },
                None => OwnerRepoResp {
                    owner: None,
                    repo: None,
                },
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        "workbench.pr_route_path" => {
            let req: PrRouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: pr_route_path(&req.owner, &req.repo, req.number),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.path_from_github_url" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: workbench_path_from_github_url(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.resolve_external_url" => {
            let req: ResolveUrlReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let decision = resolve_external_url(
                &req.url,
                req.open_prs_in_workbench,
                req.open_links_in_browser,
                req.option_held,
            );
            serde_json::to_string(&decision).map_err(|e| e.to_string())
        }
        "workbench.filter_bucket_side" => {
            let req: FilterBucketSideReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let (suggestion_indices, draft_indices, thread_indices) = filter_bucket_side(
                &req.side,
                &req.suggestion_sides,
                &req.draft_sides,
                &req.thread_sides,
            );
            serde_json::to_string(&FilterBucketSideResp {
                suggestion_indices,
                draft_indices,
                thread_indices,
            })
            .map_err(|e| e.to_string())
        }
        "workbench.inline_annotations" => {
            let req: InlineAnnotationsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let buckets = inline_annotations(&req.path, &req.draft_comments, &req.gh_threads);
            serde_json::to_string(&InlineAnnotationsResp { buckets }).map_err(|e| e.to_string())
        }
        "workbench.file_annotation_counts" => {
            let req: InlineAnnotationsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let counts = file_annotation_counts(&req.path, &req.draft_comments, &req.gh_threads);
            serde_json::to_string(&counts).map_err(|e| e.to_string())
        }
        "workbench.angle_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&angle_meta(&req.value)).map_err(|e| e.to_string())
        }
        "workbench.severity_meta" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&severity_meta(&req.value)).map_err(|e| e.to_string())
        }
        "workbench.is_check_failure" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_check_failure(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.ci_tone" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: ci_tone(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.review_event_label" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: review_event_label(&req.value).to_string(),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.pr_nav_id" => {
            let req: PrRouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: pr_nav_id(&req.owner, &req.repo, req.number),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.file_nav_id" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: file_nav_id(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "workbench.parse_nav_activate" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&NavActivateResp {
                action: parse_nav_activate(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown workbench op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_owner_and_name() {
        assert_eq!(
            parse_repo_owner_and_name("acme/vesper"),
            Some(("acme".to_string(), "vesper".to_string()))
        );
        assert_eq!(
            parse_repo_owner_and_name("https://github.com/acme/vesper.git"),
            Some(("acme".to_string(), "vesper".to_string()))
        );
        assert_eq!(
            parse_repo_owner_and_name("git@github.com:acme/vesper.git"),
            Some(("acme".to_string(), "vesper".to_string()))
        );
        assert_eq!(parse_repo_owner_and_name("not-a-repo"), None);
        assert_eq!(parse_repo_owner_and_name("   "), None);
    }

    #[test]
    fn filters_and_sorts_scopes() {
        let items = vec![
            FilterItemInput {
                index: 0,
                id: "acme/vesper#1".to_string(),
                title: "Authored passing".to_string(),
                repository: "acme/vesper".to_string(),
                author_login: "me".to_string(),
                head_ref: "feat/a".to_string(),
                number: 1,
                ci_state: "passing".to_string(),
                authored: true,
                review_requested: false,
                local_review_status: String::new(),
                updated_at: "2026-11-30T05:00:00Z".to_string(),
            },
            FilterItemInput {
                index: 1,
                id: "acme/vesper#2".to_string(),
                title: "Review failing CI".to_string(),
                repository: "acme/vesper".to_string(),
                author_login: "alice".to_string(),
                head_ref: "feat/b".to_string(),
                number: 2,
                ci_state: "failing".to_string(),
                authored: false,
                review_requested: true,
                local_review_status: "pending_approval".to_string(),
                updated_at: "2026-11-30T04:00:00Z".to_string(),
            },
            FilterItemInput {
                index: 2,
                id: "acme/vesper#3".to_string(),
                title: "Review passing".to_string(),
                repository: "acme/vesper".to_string(),
                author_login: "bob".to_string(),
                head_ref: "feat/c".to_string(),
                number: 3,
                ci_state: "passing".to_string(),
                authored: false,
                review_requested: true,
                local_review_status: String::new(),
                updated_at: "2026-11-30T06:00:00Z".to_string(),
            },
        ];

        assert_eq!(filter_and_sort(&items, "all", ""), vec![1, 2, 0]);
        assert_eq!(filter_and_sort(&items, "review_requested", ""), vec![1, 2]);
        assert_eq!(filter_and_sort(&items, "authored", ""), vec![0]);
        assert_eq!(filter_and_sort(&items, "failing_ci", ""), vec![1]);
        assert_eq!(filter_and_sort(&items, "all", "bob"), vec![2]);
        assert_eq!(filter_and_sort(&items, "all", "#2"), vec![1]);
    }

    #[test]
    fn resolves_external_urls_and_github_paths() {
        let pr_url = "https://github.com/acme/vesper/pull/42/files?w=1#diff-123";
        let www_url = "https://www.github.com/acme/vesper/pull/42";
        let issue_url = "https://github.com/acme/vesper/issues/42";

        assert_eq!(
            workbench_path_from_github_url(pr_url).as_deref(),
            Some("/prs/acme/vesper/42")
        );
        assert_eq!(
            workbench_path_from_github_url(www_url).as_deref(),
            Some("/prs/acme/vesper/42")
        );
        assert_eq!(workbench_path_from_github_url(issue_url), None);

        let d1 = resolve_external_url(pr_url, true, true, false);
        assert_eq!(d1.kind, "pr_workbench");
        assert_eq!(d1.path.as_deref(), Some("/prs/acme/vesper/42"));

        let d2 = resolve_external_url(pr_url, true, true, true);
        assert_eq!(d2.kind, "system_browser");

        let d3 = resolve_external_url(issue_url, true, true, false);
        assert_eq!(d3.kind, "vesper_browser");
    }

    #[test]
    fn buckets_annotations_and_sorts_severity() {
        let comments = vec![
            AnnotationCommentInput {
                index: 0,
                id: "s-nit".to_string(),
                path: "server/main.go".to_string(),
                line: 10,
                severity: "nit".to_string(),
                status: "suggested".to_string(),
            },
            AnnotationCommentInput {
                index: 1,
                id: "s-blocker".to_string(),
                path: "./server/main.go".to_string(),
                line: 10,
                severity: "blocker".to_string(),
                status: "suggested".to_string(),
            },
            AnnotationCommentInput {
                index: 2,
                id: "s-dismissed".to_string(),
                path: "server/main.go".to_string(),
                line: 10,
                severity: "warning".to_string(),
                status: "dismissed".to_string(),
            },
            AnnotationCommentInput {
                index: 3,
                id: "d-1".to_string(),
                path: "server/main.go".to_string(),
                line: 10,
                severity: String::new(),
                status: "draft".to_string(),
            },
        ];
        let threads = vec![AnnotationThreadInput {
            index: 0,
            path: "/server/main.go".to_string(),
            line: 10,
            resolved: false,
        }];

        let buckets = inline_annotations("server/main.go", &comments, &threads);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].line, 10);
        assert_eq!(buckets[0].suggestion_indices, vec![1, 0]);
        assert_eq!(buckets[0].draft_indices, vec![3]);
        assert_eq!(buckets[0].thread_indices, vec![0]);

        let counts = file_annotation_counts("server/main.go", &comments, &threads);
        assert_eq!(counts.suggestions, 2);
        assert_eq!(counts.drafts, 1);
        assert_eq!(counts.unresolved_threads, 1);
    }

    #[test]
    fn metadata_and_nav_helpers() {
        assert_eq!(angle_meta("migrations_perf").label, "Migrations & Perf");
        assert_eq!(angle_meta("custom_angle").label, "Custom Angle");
        assert_eq!(angle_meta("").label, "General");
        assert_eq!(severity_meta("blocker").rank, 0);
        assert_eq!(severity_meta("unknown").rank, 4);
        assert!(is_check_failure("timed_out"));
        assert!(!is_check_failure("success"));
        assert_eq!(ci_tone("passing"), "done");
        assert_eq!(review_event_label("REQUEST_CHANGES"), "Request Changes");

        let nav = parse_nav_activate("pr:acme/vesper#42").unwrap();
        assert_eq!(nav.kind, "open_pr");
        assert_eq!(nav.owner.as_deref(), Some("acme"));
        assert_eq!(nav.repo.as_deref(), Some("vesper"));
        assert_eq!(nav.number, Some(42));
    }
}
