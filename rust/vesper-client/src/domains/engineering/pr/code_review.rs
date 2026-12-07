//! Portable Chat Code Review logic: hunk flattening, FNV-1a fingerprinting, file grouping,
//! comment formatting, last-turn filtering, and byte formatting (`ChatCodeReviewLogic.swift`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrFlattenHunkInput {
    pub row_kinds: Vec<String>,
}

pub type FlattenHunkInput = EnPrFlattenHunkInput;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlattenedItemOutput {
    pub kind: String,
    pub hunk_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_index: Option<usize>,
}

/// Flattens parsed hunks into a virtualizable sequence with precomputed Shiki line indices.
pub fn flatten_hunks(hunks: &[FlattenHunkInput]) -> Vec<FlattenedItemOutput> {
    let cap: usize = hunks.iter().map(|h| 1 + h.row_kinds.len()).sum();
    let mut items = Vec::with_capacity(cap);
    for (hunk_index, hunk) in hunks.iter().enumerate() {
        items.push(FlattenedItemOutput {
            kind: "header".to_string(),
            hunk_index,
            row_index: None,
            token_index: None,
        });
        let mut token_index = 0usize;
        for (row_index, row_kind) in hunk.row_kinds.iter().enumerate() {
            if row_kind != "hunk" && row_kind != "meta" {
                items.push(FlattenedItemOutput {
                    kind: "row".to_string(),
                    hunk_index,
                    row_index: Some(row_index),
                    token_index: Some(token_index),
                });
                token_index += 1;
            } else {
                items.push(FlattenedItemOutput {
                    kind: "row".to_string(),
                    hunk_index,
                    row_index: Some(row_index),
                    token_index: None,
                });
            }
        }
    }
    items
}

/// Deterministic FNV-1a 64-bit fingerprint for keying parsed hunk & highlight caches.
pub fn content_fingerprint(text: Option<&str>) -> u64 {
    let Some(text) = text else {
        return 0;
    };
    let mut hash: u64 = 14_695_981_039_346_656_037;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash
}

pub fn comment_key(path: &str, line: i64, side: &str) -> String {
    format!("{side}:{path}:{line}")
}

pub fn repo_name(url: &str) -> String {
    let mut out = url;
    if let Some(rest) = out.strip_prefix("https://github.com/") {
        out = rest;
    } else if let Some(rest) = out.strip_prefix("git@github.com:") {
        out = rest;
    }
    if let Some(rest) = out.strip_suffix(".git") {
        out = rest;
    }
    out.to_string()
}

pub fn base_name(path: &str) -> String {
    match path.rfind('/') {
        Some(slash) => path.get(slash + 1..).unwrap_or(path).to_string(),
        None => path.to_string(),
    }
}

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
pub struct EnPrFileStats {
    pub additions: i64,
    pub deletions: i64,
}

pub type FileStatsInput = EnPrFileStats;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct EnPrTotals {
    pub additions: i64,
    pub deletions: i64,
}

pub type TotalsOutput = EnPrTotals;

pub fn totals(files: &[FileStatsInput]) -> TotalsOutput {
    let mut additions = 0i64;
    let mut deletions = 0i64;
    for file in files {
        additions += file.additions;
        deletions += file.deletions;
    }
    TotalsOutput {
        additions,
        deletions,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileGroupIndices {
    pub dir: String,
    pub indices: Vec<usize>,
}

/// Groups file indices by directory, sorted lexicographically by directory and then by file path.
pub fn grouped_files(paths: &[String]) -> Vec<FileGroupIndices> {
    let mut by_dir: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    for (index, path) in paths.iter().enumerate() {
        let dir = match path.rfind('/') {
            Some(slash) => path.get(..slash).unwrap_or_default().to_string(),
            None => String::new(),
        };
        by_dir.entry(dir).or_default().push((path.clone(), index));
    }

    by_dir
        .into_iter()
        .map(|(dir, mut entries)| {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            FileGroupIndices {
                dir,
                indices: entries.into_iter().map(|(_, idx)| idx).collect(),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Deserialize)]
pub struct LineCommentInput {
    pub path: String,
    pub line: i64,
    pub side: String,
    pub code: String,
    pub body: String,
}

/// Formats pending line comments into a single review message anchored to `file:line`.
pub fn review_message(comments: &[LineCommentInput], branch: Option<&str>) -> String {
    let mut kept: Vec<&LineCommentInput> = comments
        .iter()
        .filter(|c| !c.body.trim().is_empty())
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    kept.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));

    let parts: Vec<String> = kept
        .iter()
        .map(|c| {
            let removed_tag = if c.side == "old" {
                " (removed line)"
            } else {
                ""
            };
            let where_str = format!("`{}:{}`{removed_tag}", c.path, c.line);
            let trimmed_code = c.code.trim();
            let quote = if trimmed_code.is_empty() {
                String::new()
            } else {
                let prefix: String = trimmed_code.chars().take(200).collect();
                format!("\n  > {prefix}")
            };
            let indented_body = c.body.trim().replace('\n', "\n  ");
            format!("- {where_str}{quote}\n  {indented_body}")
        })
        .collect();

    let n = kept.len();
    let subject = match branch {
        Some(b) if !b.is_empty() => format!("`{b}`"),
        _ => "your changes".to_string(),
    };
    let word = if n == 1 { "comment" } else { "comments" };
    format!(
        "Review of {subject} ({n} {word}). Please address each:\n\n{}",
        parts.join("\n")
    )
}

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrTurnMessageInput {
    pub role: String,
    #[serde(default)]
    pub change_repos: Vec<Option<String>>,
}

pub type TurnMessageInput = EnPrTurnMessageInput;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastTurnChangesOutput {
    pub message_index: Option<usize>,
    pub change_indices: Vec<usize>,
}

pub fn last_turn_changes(
    messages: &[TurnMessageInput],
    review_repo: Option<&str>,
    primary_repo: Option<&str>,
) -> LastTurnChangesOutput {
    let Some((msg_idx, msg)) = messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, m)| m.role == "assistant" && !m.change_repos.is_empty())
    else {
        return LastTurnChangesOutput {
            message_index: None,
            change_indices: Vec::new(),
        };
    };

    let Some(target_repo) = review_repo else {
        return LastTurnChangesOutput {
            message_index: Some(msg_idx),
            change_indices: (0..msg.change_repos.len()).collect(),
        };
    };

    let change_indices = msg
        .change_repos
        .iter()
        .enumerate()
        .filter_map(|(i, repo_opt)| {
            let matches = match repo_opt.as_deref() {
                Some(repo) if !repo.is_empty() => repo == target_repo,
                _ => primary_repo == Some(target_repo),
            };
            matches.then_some(i)
        })
        .collect();

    LastTurnChangesOutput {
        message_index: Some(msg_idx),
        change_indices,
    }
}

pub fn format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        let s = format!("{kb:.1}");
        let trimmed = s.strip_suffix(".0").unwrap_or(&s);
        return format!("{trimmed} KB");
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EnPrCommentSide {
    New,
    Old,
}

impl EnPrCommentSide {
    fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Old => "old",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrLineComment {
    pub path: String,
    pub line: i64,
    pub side: EnPrCommentSide,
    pub code: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrFlattenedItem {
    pub kind: String,
    pub hunk_index: i64,
    pub row_index: Option<i64>,
    pub token_index: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrFileGroupIndices {
    pub dir: String,
    pub indices: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrLastTurnChanges {
    pub message_index: Option<i64>,
    pub change_indices: Vec<i64>,
}

#[uniffi::export]
pub fn en_pr_cr_flatten_hunks(hunks: Vec<EnPrFlattenHunkInput>) -> Vec<EnPrFlattenedItem> {
    flatten_hunks(&hunks)
        .into_iter()
        .map(|item| EnPrFlattenedItem {
            kind: item.kind,
            hunk_index: item.hunk_index as i64,
            row_index: item.row_index.map(|i| i as i64),
            token_index: item.token_index.map(|i| i as i64),
        })
        .collect()
}

#[uniffi::export]
pub fn en_pr_cr_content_fingerprint(text: Option<String>) -> u64 {
    content_fingerprint(text.as_deref())
}

#[uniffi::export]
pub fn en_pr_cr_comment_key(path: String, line: i64, side: EnPrCommentSide) -> String {
    comment_key(&path, line, side.as_str())
}

#[uniffi::export]
pub fn en_pr_cr_repo_name(url: String) -> String {
    repo_name(&url)
}

#[uniffi::export]
pub fn en_pr_cr_base_name(path: String) -> String {
    base_name(&path)
}

#[uniffi::export]
pub fn en_pr_cr_totals(files: Vec<EnPrFileStats>) -> EnPrTotals {
    totals(&files)
}

#[uniffi::export]
pub fn en_pr_cr_grouped_files(paths: Vec<String>) -> Vec<EnPrFileGroupIndices> {
    grouped_files(&paths)
        .into_iter()
        .map(|g| EnPrFileGroupIndices {
            dir: g.dir,
            indices: g.indices.into_iter().map(|i| i as i64).collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn en_pr_cr_review_message(comments: Vec<EnPrLineComment>, branch: Option<String>) -> String {
    let inputs: Vec<LineCommentInput> = comments
        .into_iter()
        .map(|c| LineCommentInput {
            path: c.path,
            line: c.line,
            side: c.side.as_str().to_string(),
            code: c.code,
            body: c.body,
        })
        .collect();
    review_message(&inputs, branch.as_deref())
}

#[uniffi::export]
pub fn en_pr_cr_last_turn_changes(
    messages: Vec<EnPrTurnMessageInput>,
    review_repo: Option<String>,
    primary_repo: Option<String>,
) -> EnPrLastTurnChanges {
    let out = last_turn_changes(&messages, review_repo.as_deref(), primary_repo.as_deref());
    EnPrLastTurnChanges {
        message_index: out.message_index.map(|i| i as i64),
        change_indices: out.change_indices.into_iter().map(|i| i as i64).collect(),
    }
}

#[uniffi::export]
pub fn en_pr_cr_format_bytes(bytes: i64) -> String {
    format_bytes(bytes)
}

// --- Wire structs & dispatcher ---

#[derive(Deserialize)]
struct FlattenHunksReq {
    hunks: Vec<FlattenHunkInput>,
}

#[derive(Serialize)]
struct FlattenHunksResp {
    items: Vec<FlattenedItemOutput>,
}

#[derive(Deserialize)]
struct FingerprintReq {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Serialize)]
struct FingerprintResp {
    fingerprint: u64,
}

#[derive(Deserialize)]
struct CommentKeyReq {
    path: String,
    line: i64,
    side: String,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Deserialize)]
struct TotalsReq {
    files: Vec<FileStatsInput>,
}

#[derive(Deserialize)]
struct GroupedFilesReq {
    paths: Vec<String>,
}

#[derive(Serialize)]
struct GroupedFilesResp {
    groups: Vec<FileGroupIndices>,
}

#[derive(Deserialize)]
struct ReviewMessageReq {
    comments: Vec<LineCommentInput>,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastTurnChangesReq {
    messages: Vec<TurnMessageInput>,
    #[serde(default)]
    review_repo: Option<String>,
    #[serde(default)]
    primary_repo: Option<String>,
}

#[derive(Deserialize)]
struct FormatBytesReq {
    bytes: i64,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "code_review.flatten_hunks" => {
            let req: FlattenHunksReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&FlattenHunksResp {
                items: flatten_hunks(&req.hunks),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.content_fingerprint" => {
            let req: FingerprintReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&FingerprintResp {
                fingerprint: content_fingerprint(req.text.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.comment_key" => {
            let req: CommentKeyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: comment_key(&req.path, req.line, &req.side),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.repo_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: repo_name(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.base_name" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: base_name(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.totals" => {
            let req: TotalsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&totals(&req.files)).map_err(|e| e.to_string())
        }
        "code_review.grouped_files" => {
            let req: GroupedFilesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&GroupedFilesResp {
                groups: grouped_files(&req.paths),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.review_message" => {
            let req: ReviewMessageReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: review_message(&req.comments, req.branch.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "code_review.last_turn_changes" => {
            let req: LastTurnChangesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let out = last_turn_changes(
                &req.messages,
                req.review_repo.as_deref(),
                req.primary_repo.as_deref(),
            );
            serde_json::to_string(&out).map_err(|e| e.to_string())
        }
        "code_review.format_bytes" => {
            let req: FormatBytesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: format_bytes(req.bytes),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown code_review op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_and_base_name() {
        assert_eq!(
            repo_name("https://github.com/liamphmurphy/Vesper.git"),
            "liamphmurphy/Vesper"
        );
        assert_eq!(repo_name("git@github.com:org/repo.git"), "org/repo");
        assert_eq!(base_name("macos/Sources/App.swift"), "App.swift");
        assert_eq!(base_name("README.md"), "README.md");
    }

    #[test]
    fn formats_review_message() {
        let comments = vec![
            LineCommentInput {
                path: "b.swift".to_string(),
                line: 20,
                side: "old".to_string(),
                code: "  let x = 1  ".to_string(),
                body: "Why remove this?".to_string(),
            },
            LineCommentInput {
                path: "a.swift".to_string(),
                line: 5,
                side: "new".to_string(),
                code: "func foo()".to_string(),
                body: "Add docs\nwith examples".to_string(),
            },
            LineCommentInput {
                path: "a.swift".to_string(),
                line: 9,
                side: "new".to_string(),
                code: "ignored".to_string(),
                body: "   ".to_string(),
            },
        ];
        let msg = review_message(&comments, Some("feat/demo"));
        assert!(msg.starts_with("Review of `feat/demo` (2 comments). Please address each:\n\n"));
        assert!(msg.contains("- `a.swift:5`\n  > func foo()\n  Add docs\n  with examples"));
        assert!(msg.contains("- `b.swift:20` (removed line)\n  > let x = 1\n  Why remove this?"));
        assert!(!msg.contains("a.swift:9"));
        assert_eq!(review_message(&[], None), "");
    }

    #[test]
    fn groups_files_flattens_hunks_and_fingerprints() {
        let paths = vec![
            "src/b.ts".to_string(),
            "README.md".to_string(),
            "src/a.ts".to_string(),
        ];
        let groups = grouped_files(&paths);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].dir, "");
        assert_eq!(groups[0].indices, vec![1]);
        assert_eq!(groups[1].dir, "src");
        assert_eq!(groups[1].indices, vec![2, 0]);

        let hunks = vec![
            FlattenHunkInput {
                row_kinds: vec![
                    "context".to_string(),
                    "deletion".to_string(),
                    "addition".to_string(),
                    "meta".to_string(),
                ],
            },
            FlattenHunkInput {
                row_kinds: vec!["context".to_string(), "addition".to_string()],
            },
        ];
        let flat = flatten_hunks(&hunks);
        assert_eq!(flat.len(), 8);
        let tokens: Vec<usize> = flat.iter().filter_map(|i| i.token_index).collect();
        assert_eq!(tokens, vec![0, 1, 2, 0, 1]);

        let fp_a = content_fingerprint(Some("@@ -1 +1 @@\n-foo\n+bar\n"));
        let fp_b = content_fingerprint(Some("@@ -1 +1 @@\n-foo\n+baz\n"));
        assert_ne!(fp_a, fp_b);
        assert_eq!(content_fingerprint(None), 0);

        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }
}
