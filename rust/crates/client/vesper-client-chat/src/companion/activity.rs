//! iOS Companion Activity tab filtering, sorting, run controls, harness metadata,
//! and changed-files folding (`CompanionActivityLogic.swift`).

use std::collections::HashMap;

use vesper_client_store::turn_activity::ta_bare_tool;

use super::time::{
    is_live_run_state, is_terminal_run_state, parse_rfc3339_epoch_secs, rfc3339_epoch_or_zero,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompActivityRunInput {
    pub id: String,
    pub state: String,
    pub purpose: String,
    pub wait_reason: Option<String>,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompActivityChatInput {
    pub id: String,
    pub state: String,
    pub archived: bool,
    pub last_message_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompActivityWorkflowInput {
    pub id: String,
    pub state: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompActivityScheduledRunInput {
    pub state: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompActivityScheduledTaskInput {
    pub enabled: bool,
    pub next_run_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompRunFileEventInput {
    pub event_type: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompRunFileEntry {
    pub path: String,
    pub writes: i64,
    pub reads: i64,
    pub additions: i64,
    pub deletions: i64,
    /// One compact hunk per edit or write, in the order the turn made them.
    pub hunks: Vec<CcCompDiffHunk>,
    /// The turn's first write to the file was a whole-file `Write` and it never read the file
    /// first, so it most likely created it.
    pub is_new_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompDiffLineKind {
    Context,
    Added,
    Removed,
}

/// A piece of a diff line; `changed` marks the words that differ from its paired line.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompDiffSegment {
    pub text: String,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompDiffLine {
    pub kind: CcCompDiffLineKind,
    /// The line's number in the file (the new file for context and added lines, the old file for
    /// removed ones), or nil when the tool call didn't reveal where the edit landed.
    pub line_number: Option<i64>,
    pub segments: Vec<CcCompDiffSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompDiffHunk {
    pub lines: Vec<CcCompDiffLine>,
    /// Changed lines past the cap that are left out of `lines`.
    pub omitted_lines: i64,
}

/// Most lines kept per hunk; a whole-file write of thousands of lines keeps only its start.
const HUNK_LINE_CAP: usize = 80;
/// Unchanged lines kept on each side of an edit.
const HUNK_CONTEXT: usize = 1;

#[uniffi::export]
pub fn cc_comp_activity_needs_attention(state: String, wait_reason: Option<String>) -> bool {
    if state != "waiting" && state != "paused" {
        return false;
    }
    match wait_reason.as_deref() {
        None => state == "paused",
        Some(reason) => reason != "delegation" && reason != "checks",
    }
}

#[uniffi::export]
pub fn cc_comp_activity_live_run_indices(runs: Vec<CcCompActivityRunInput>) -> Vec<i64> {
    let mut matched: Vec<(usize, &CcCompActivityRunInput)> = runs
        .iter()
        .enumerate()
        .filter(|(_, r)| is_live_run_state(&r.state) && r.purpose != "chat")
        .collect();

    matched.sort_by(|(_, a), (_, b)| {
        let wa = cc_comp_activity_needs_attention(a.state.clone(), a.wait_reason.clone());
        let wb = cc_comp_activity_needs_attention(b.state.clone(), b.wait_reason.clone());
        if wa != wb {
            return wb.cmp(&wa);
        }
        let ta = rfc3339_epoch_or_zero(Some(&a.started_at));
        let tb = rfc3339_epoch_or_zero(Some(&b.started_at));
        if ta != tb {
            return tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal);
        }
        a.id.cmp(&b.id)
    });

    matched.into_iter().map(|(i, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_activity_running_chat_indices(chats: Vec<CcCompActivityChatInput>) -> Vec<i64> {
    let mut matched: Vec<(usize, &CcCompActivityChatInput)> = chats
        .iter()
        .enumerate()
        .filter(|(_, c)| c.state == "running" && !c.archived)
        .collect();

    matched.sort_by(|(_, a), (_, b)| {
        let ta = rfc3339_epoch_or_zero(a.last_message_at.as_deref().or(Some(&a.updated_at)));
        let tb = rfc3339_epoch_or_zero(b.last_message_at.as_deref().or(Some(&b.updated_at)));
        if ta != tb {
            return tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal);
        }
        a.id.cmp(&b.id)
    });

    matched.into_iter().map(|(i, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_activity_active_workflow_indices(
    runs: Vec<CcCompActivityWorkflowInput>,
) -> Vec<i64> {
    let mut matched: Vec<(usize, &CcCompActivityWorkflowInput)> = runs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.state == "running" || r.state == "waiting")
        .collect();

    matched.sort_by(|(_, a), (_, b)| {
        let wa = a.state == "waiting";
        let wb = b.state == "waiting";
        if wa != wb {
            return wb.cmp(&wa);
        }
        let ta = rfc3339_epoch_or_zero(Some(&a.created_at));
        let tb = rfc3339_epoch_or_zero(Some(&b.created_at));
        if ta != tb {
            return tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal);
        }
        a.id.cmp(&b.id)
    });

    matched.into_iter().map(|(i, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_activity_running_scheduled_indices(
    runs: Vec<CcCompActivityScheduledRunInput>,
) -> Vec<i64> {
    let mut matched: Vec<(usize, f64)> = runs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.state == "running" || r.state == "waiting")
        .map(|(i, r)| (i, rfc3339_epoch_or_zero(Some(&r.started_at))))
        .collect();

    matched.sort_by(|(_, ta), (_, tb)| tb.partial_cmp(ta).unwrap_or(std::cmp::Ordering::Equal));
    matched.into_iter().map(|(i, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_activity_upcoming_scheduled_indices(
    tasks: Vec<CcCompActivityScheduledTaskInput>,
    now_epoch_secs: f64,
    limit: i64,
) -> Vec<i64> {
    if limit <= 0 {
        return vec![];
    }
    let mut matched: Vec<(usize, f64)> = tasks
        .iter()
        .enumerate()
        .filter_map(|(i, task)| {
            if !task.enabled {
                return None;
            }
            let next_epoch = task
                .next_run_at
                .as_deref()
                .and_then(parse_rfc3339_epoch_secs)?;
            if next_epoch >= now_epoch_secs {
                Some((i, next_epoch))
            } else {
                None
            }
        })
        .collect();

    matched.sort_by(|(_, ta), (_, tb)| ta.partial_cmp(tb).unwrap_or(std::cmp::Ordering::Equal));
    matched
        .into_iter()
        .take(limit as usize)
        .map(|(i, _)| i as i64)
        .collect()
}

#[uniffi::export]
pub fn cc_comp_activity_run_title(work_title: Option<String>, purpose: String) -> String {
    if let Some(work) = work_title
        && !work.is_empty()
    {
        return work;
    }
    format!("{} run", capitalize_words(&purpose))
}

#[uniffi::export]
pub fn cc_comp_activity_state_label(state: String, wait_reason: Option<String>) -> String {
    match state.as_str() {
        "waiting_for_quota" => "Waiting for quota".to_string(),
        "waiting" => match wait_reason.as_deref().unwrap_or("") {
            "approval" => "Waiting for approval".to_string(),
            "human_reply" => "Waiting for your reply".to_string(),
            "mockup_review" => "Waiting for mockup review".to_string(),
            "delegation" => "Waiting on a delegated run".to_string(),
            "checks" => "Checking results".to_string(),
            "pause" => "Paused".to_string(),
            _ => "Waiting".to_string(),
        },
        _ => capitalize_words(&state.replace('_', " ")),
    }
}

#[uniffi::export]
pub fn cc_comp_activity_controls(
    state: String,
    purpose: String,
    wait_reason: Option<String>,
) -> Vec<String> {
    let terminal = is_terminal_run_state(&state);
    if purpose == "chat" {
        return if terminal {
            vec![]
        } else {
            vec!["cancel".to_string()]
        };
    }
    if terminal {
        return vec![];
    }
    match state.as_str() {
        "running" => vec!["pause".to_string(), "cancel".to_string()],
        "waiting" => {
            if wait_reason.as_deref() == Some("checks") {
                vec!["cancel".to_string()]
            } else {
                vec!["pause".to_string(), "cancel".to_string()]
            }
        }
        "paused" | "waiting_for_quota" => vec!["resume".to_string(), "cancel".to_string()],
        _ => vec!["cancel".to_string()],
    }
}

#[uniffi::export]
pub fn cc_comp_activity_control_label(action: String) -> String {
    match action.as_str() {
        "pause" => "Pause".to_string(),
        "resume" => "Resume".to_string(),
        "cancel" => "Cancel".to_string(),
        "retry" => "Retry".to_string(),
        _ => capitalize_words(&action),
    }
}

#[uniffi::export]
pub fn cc_comp_activity_harness_symbol(harness: String) -> String {
    match harness.as_str() {
        "claude-code" => "sparkle".to_string(),
        "codex" => "chevron.left.forwardslash.chevron.right".to_string(),
        "antigravity" => "arrow.up.circle".to_string(),
        "local" => "desktopcomputer".to_string(),
        _ => "cpu".to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_activity_harness_label(harness: String) -> String {
    match harness.as_str() {
        "claude-code" => "Claude Code".to_string(),
        "codex" => "Codex".to_string(),
        "antigravity" => "Antigravity".to_string(),
        "local" => "Local".to_string(),
        _ => harness,
    }
}

#[uniffi::export]
pub fn cc_comp_activity_fold_files(
    events: Vec<CcCompRunFileEventInput>,
    workspace_path: Option<String>,
    include_hunks: bool,
) -> Vec<CcCompRunFileEntry> {
    const WRITE_TOOLS: &[&str] = &[
        "Edit",
        "edit",
        "MultiEdit",
        "Write",
        "write",
        "NotebookEdit",
    ];
    const READ_TOOLS: &[&str] = &["Read", "read", "read_file"];

    #[derive(Default)]
    struct Tally {
        writes: i64,
        reads: i64,
        additions: i64,
        deletions: i64,
        hunks: Vec<CcCompDiffHunk>,
        is_new_file: bool,
    }

    // A Claude `Edit` result quotes the edited region with `cat -n` line numbers, which is the
    // only place the edit's position in the file shows up. Skip parsing results when hunks
    // aren't requested.
    let mut results: HashMap<String, String> = HashMap::new();
    let mut parsed: Vec<serde_json::Value> = Vec::new();
    for event in events {
        let is_call = event.event_type == "tool_call";
        if !is_call && (!include_hunks || event.event_type != "tool_result") {
            continue;
        }
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&event.payload_json) else {
            continue;
        };
        if is_call {
            parsed.push(payload);
        } else if let (Some(id), Some(output)) = (
            payload.get("id").and_then(|v| v.as_str()),
            payload.get("output").and_then(|v| v.as_str()),
        ) && payload.get("is_error").and_then(|v| v.as_bool()) != Some(true)
        {
            results.insert(id.to_string(), output.to_string());
        }
    }

    let mut order: Vec<String> = Vec::new();
    let mut tallies: HashMap<String, Tally> = HashMap::new();

    for payload in parsed {
        let raw_tool = payload.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        let tool = ta_bare_tool(raw_tool.to_string());
        let is_write = WRITE_TOOLS.contains(&tool.as_str());
        if !is_write && !READ_TOOLS.contains(&tool.as_str()) {
            continue;
        }
        let input = payload
            .get("input")
            .cloned()
            .unwrap_or(serde_json::Value::Object(Default::default()));
        let raw_path = input
            .get("file_path")
            .and_then(|v| v.as_str())
            .or_else(|| input.get("path").and_then(|v| v.as_str()))
            .or_else(|| input.get("notebook_path").and_then(|v| v.as_str()))
            .unwrap_or("");
        if raw_path.is_empty() {
            continue;
        }
        let path = relative_path(raw_path, workspace_path.as_deref());
        if !tallies.contains_key(&path) {
            order.push(path.clone());
        }
        let tally = tallies.entry(path).or_default();
        if is_write {
            if tally.writes == 0 && tally.reads == 0 && matches!(tool.as_str(), "Write" | "write") {
                tally.is_new_file = true;
            }
            tally.writes += 1;
            let result = if include_hunks {
                payload
                    .get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|id| results.get(id))
                    .map(String::as_str)
            } else {
                None
            };
            let (added, removed, hunks) = tool_diff(&tool, &input, result, include_hunks);
            tally.additions += added;
            tally.deletions += removed;
            tally.hunks.extend(hunks);
        } else {
            tally.reads += 1;
        }
    }

    let mut entries: Vec<(usize, CcCompRunFileEntry)> = order
        .into_iter()
        .enumerate()
        .map(|(idx, path)| {
            let t = tallies.remove(&path).unwrap_or_default();
            (
                idx,
                CcCompRunFileEntry {
                    path,
                    writes: t.writes,
                    reads: t.reads,
                    additions: t.additions,
                    deletions: t.deletions,
                    hunks: t.hunks,
                    is_new_file: t.is_new_file,
                },
            )
        })
        .collect();

    entries.sort_by(|(ia, a), (ib, b)| {
        let ca = a.writes > 0;
        let cb = b.writes > 0;
        if ca != cb {
            return cb.cmp(&ca);
        }
        ia.cmp(ib)
    });

    entries.into_iter().map(|(_, e)| e).collect()
}

/// `(additions, deletions, hunks)` for one write tool call from a single diff pass.
/// When `include_hunks` is false, hunks are left empty and line-number/word-diff work is skipped.
fn tool_diff(
    tool: &str,
    input: &serde_json::Value,
    result: Option<&str>,
    include_hunks: bool,
) -> (i64, i64, Vec<CcCompDiffHunk>) {
    fn str_field<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
        v.get(key).and_then(|s| s.as_str()).unwrap_or("")
    }
    match tool {
        "Edit" | "edit" => edit_diff(
            str_field(input, "old_string"),
            str_field(input, "new_string"),
            result,
            include_hunks,
        ),
        "MultiEdit" => {
            let Some(edits) = input.get("edits").and_then(|v| v.as_array()) else {
                return (0, 0, Vec::new());
            };
            let mut total_a = 0i64;
            let mut total_d = 0i64;
            let mut hunks = Vec::new();
            for edit in edits {
                let (a, d, eh) = edit_diff(
                    str_field(edit, "old_string"),
                    str_field(edit, "new_string"),
                    result,
                    include_hunks,
                );
                total_a += a;
                total_d += d;
                hunks.extend(eh);
            }
            (total_a, total_d, hunks)
        }
        "Write" | "write" => {
            let content = str_field(input, "content");
            if content.is_empty() {
                return (0, 0, Vec::new());
            }
            let raw_lines = split_diff_lines(content);
            let total = raw_lines.len();
            if !include_hunks {
                return (total as i64, 0, Vec::new());
            }
            let lines: Vec<CcCompDiffLine> = raw_lines
                .into_iter()
                .take(HUNK_LINE_CAP)
                .enumerate()
                .map(|(i, text)| plain_line(CcCompDiffLineKind::Added, Some(i as i64 + 1), text))
                .collect();
            let omitted_lines = total.saturating_sub(HUNK_LINE_CAP) as i64;
            (
                total as i64,
                0,
                vec![CcCompDiffHunk {
                    lines,
                    omitted_lines,
                }],
            )
        }
        _ => (0, 0, Vec::new()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal,
    Delete,
    Insert,
}

/// Above this many cells the middle of an edit isn't diffed line by line; its old lines are
/// all removed and its new lines all added, as the prefix/suffix trim alone would.
const LCS_CELL_CAP: usize = 250_000;

/// Above this many removed*added pairs in a single change block, skip quadratic word-pairing.
const PAIR_SIMILAR_CAP: usize = 2_500;

/// A line-level diff of `old` against `new`: common start and end trimmed, the middle aligned by
/// longest common subsequence, deletions before insertions within each change.
fn line_diff(old: &[&str], new: &[&str]) -> Vec<DiffOp> {
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let a = &old[prefix..old.len() - suffix];
    let b = &new[prefix..new.len() - suffix];

    let mut ops = vec![DiffOp::Equal; prefix];
    if a.is_empty() || b.is_empty() || (a.len() + 1) * (b.len() + 1) > LCS_CELL_CAP {
        ops.extend(std::iter::repeat_n(DiffOp::Delete, a.len()));
        ops.extend(std::iter::repeat_n(DiffOp::Insert, b.len()));
    } else {
        // lcs[i][j] = LCS length of a[i..] and b[j..].
        let w = b.len() + 1;
        let mut lcs = vec![0u32; (a.len() + 1) * w];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lcs[i * w + j] = if a[i] == b[j] {
                    lcs[(i + 1) * w + j + 1] + 1
                } else {
                    lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                ops.push(DiffOp::Equal);
                i += 1;
                j += 1;
            } else if i < a.len() && (j == b.len() || lcs[(i + 1) * w + j] >= lcs[i * w + j + 1]) {
                ops.push(DiffOp::Delete);
                i += 1;
            } else {
                ops.push(DiffOp::Insert);
                j += 1;
            }
        }
    }
    ops.extend(std::iter::repeat_n(DiffOp::Equal, suffix));
    ops
}

fn split_diff_lines(s: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = s.split('\n').collect();
    if lines.last() == Some(&"") && lines.len() > 1 {
        lines.pop();
    }
    lines
}

/// Runs `line_diff` once to produce `(additions, deletions, hunks)` for an `old_string` ->
/// `new_string` replacement. When `include_hunks` is false, stops after counting ops.
fn edit_diff(
    old_str: &str,
    new_str: &str,
    result: Option<&str>,
    include_hunks: bool,
) -> (i64, i64, Vec<CcCompDiffHunk>) {
    let old_lines = split_diff_lines(old_str);
    let new_lines = split_diff_lines(new_str);
    let ops = line_diff(&old_lines, &new_lines);
    let mut added = 0i64;
    let mut removed = 0i64;
    for &op in &ops {
        match op {
            DiffOp::Insert => added += 1,
            DiffOp::Delete => removed += 1,
            DiffOp::Equal => {}
        }
    }
    if !include_hunks || (added == 0 && removed == 0) {
        return (added, removed, Vec::new());
    }
    let hunks = build_edit_hunks(&old_lines, &new_lines, &ops, result);
    (added, removed, hunks)
}

/// Compact hunks for an already-diffed `old_lines` -> `new_lines` replacement: each run of changed
/// lines with `HUNK_CONTEXT` unchanged lines either side (runs closer than that share a hunk), and
/// similar removed/added lines marked word by word. Stops allocating past `HUNK_LINE_CAP`.
fn build_edit_hunks(
    old_lines: &[&str],
    new_lines: &[&str],
    ops: &[DiffOp],
    result: Option<&str>,
) -> Vec<CcCompDiffHunk> {
    // The old and new text start on the same file line, so one start numbers both sides.
    let start = result.and_then(|r| find_start_line(r, new_lines));
    let number = |idx: usize| start.map(|s| s + idx as i64);

    // Each op with the old/new line index it stands on.
    let mut rows: Vec<(DiffOp, usize, usize)> = Vec::with_capacity(ops.len());
    let (mut oi, mut ni) = (0usize, 0usize);
    for &op in ops {
        rows.push((op, oi, ni));
        match op {
            DiffOp::Equal => {
                oi += 1;
                ni += 1;
            }
            DiffOp::Delete => oi += 1,
            DiffOp::Insert => ni += 1,
        }
    }

    let changed: Vec<usize> = (0..rows.len())
        .filter(|&r| rows[r].0 != DiffOp::Equal)
        .collect();
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for &r in &changed {
        match groups.last_mut() {
            Some((_, end)) if r <= *end + 2 * HUNK_CONTEXT + 1 => *end = r,
            _ => groups.push((r, r)),
        }
    }

    groups
        .into_iter()
        .map(|(first, last)| {
            let from = first.saturating_sub(HUNK_CONTEXT);
            let to = (last + HUNK_CONTEXT + 1).min(rows.len());
            let mut lines: Vec<CcCompDiffLine> = Vec::with_capacity((to - from).min(HUNK_LINE_CAP));
            let mut omitted = 0usize;
            let mut r = from;
            while r < to {
                let (op, _, n) = rows[r];
                if op == DiffOp::Equal {
                    if lines.len() < HUNK_LINE_CAP {
                        lines.push(plain_line(
                            CcCompDiffLineKind::Context,
                            number(n),
                            new_lines[n],
                        ));
                    } else {
                        omitted += 1;
                    }
                    r += 1;
                    continue;
                }
                // One change block: its deletions, then its insertions.
                let block_end = (r..to).find(|&k| rows[k].0 == DiffOp::Equal).unwrap_or(to);
                if lines.len() >= HUNK_LINE_CAP {
                    omitted += block_end - r;
                    r = block_end;
                    continue;
                }
                let removed: Vec<usize> = (r..block_end)
                    .filter(|&k| rows[k].0 == DiffOp::Delete)
                    .map(|k| rows[k].1)
                    .collect();
                let added: Vec<usize> = (r..block_end)
                    .filter(|&k| rows[k].0 == DiffOp::Insert)
                    .map(|k| rows[k].2)
                    .collect();
                let pairs = if removed.len().saturating_mul(added.len()) <= PAIR_SIMILAR_CAP {
                    pair_similar(
                        &removed.iter().map(|&i| old_lines[i]).collect::<Vec<_>>(),
                        &added.iter().map(|&i| new_lines[i]).collect::<Vec<_>>(),
                    )
                } else {
                    Vec::new()
                };
                for (k, &i) in removed.iter().enumerate() {
                    if lines.len() >= HUNK_LINE_CAP {
                        omitted += removed.len() - k;
                        break;
                    }
                    lines.push(CcCompDiffLine {
                        kind: CcCompDiffLineKind::Removed,
                        line_number: number(i),
                        segments: match pairs.iter().find(|p| p.0 == k) {
                            Some(&(_, m)) => word_segments(old_lines[i], new_lines[added[m]]),
                            None => unchanged(old_lines[i]),
                        },
                    });
                }
                for (m, &i) in added.iter().enumerate() {
                    if lines.len() >= HUNK_LINE_CAP {
                        omitted += added.len() - m;
                        break;
                    }
                    lines.push(CcCompDiffLine {
                        kind: CcCompDiffLineKind::Added,
                        line_number: number(i),
                        segments: match pairs.iter().find(|p| p.1 == m) {
                            Some(&(k, _)) => word_segments(new_lines[i], old_lines[removed[k]]),
                            None => unchanged(new_lines[i]),
                        },
                    });
                }
                r = block_end;
            }
            CcCompDiffHunk {
                lines,
                omitted_lines: omitted as i64,
            }
        })
        .collect()
}

/// Pairs removed with added lines (in order, each used once) when they're similar enough that
/// marking the changed words helps: a rewrite of one line, not two unrelated lines.
fn pair_similar(removed: &[&str], added: &[&str]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut next = 0usize;
    for (k, old) in removed.iter().enumerate() {
        if let Some(m) = (next..added.len()).find(|&m| similarity(old, added[m]) >= 0.5) {
            pairs.push((k, m));
            next = m + 1;
        }
    }
    pairs
}

/// Share of the longer line (indentation aside) covered by the two lines' common start and end.
fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (a.trim_start(), b.trim_start());
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = ac.len().max(bc.len());
    if longest == 0 {
        return 1.0;
    }
    let mut start = 0usize;
    while start < ac.len() && start < bc.len() && ac[start] == bc[start] {
        start += 1;
    }
    let mut end = 0usize;
    while end < ac.len() - start
        && end < bc.len() - start
        && ac[ac.len() - 1 - end] == bc[bc.len() - 1 - end]
    {
        end += 1;
    }
    (start + end) as f64 / longest as f64
}

fn unchanged(text: &str) -> Vec<CcCompDiffSegment> {
    vec![CcCompDiffSegment {
        text: text.to_string(),
        changed: false,
    }]
}

fn plain_line(kind: CcCompDiffLineKind, line_number: Option<i64>, text: &str) -> CcCompDiffLine {
    CcCompDiffLine {
        kind,
        line_number,
        segments: unchanged(text),
    }
}

/// Splits `text` into unchanged and changed runs against `other`: the common start and end are
/// trimmed and the changed middle widened to whole words. Lines that share nothing but
/// indentation come back as one unmarked run, since marking the whole line adds nothing.
fn word_segments(text: &str, other: &str) -> Vec<CcCompDiffSegment> {
    let a: Vec<char> = text.chars().collect();
    let b: Vec<char> = other.chars().collect();
    let mut start = 0usize;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end = 0usize;
    while end < a.len() - start
        && end < b.len() - start
        && a[a.len() - 1 - end] == b[b.len() - 1 - end]
    {
        end += 1;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    while start > 0 && is_word(a[start - 1]) && start < a.len() - end && is_word(a[start]) {
        start -= 1;
    }
    let mut stop = a.len() - end;
    while stop < a.len() && stop > start && is_word(a[stop]) && is_word(a[stop - 1]) {
        stop += 1;
    }
    while start < stop && a[start].is_whitespace() {
        start += 1;
    }
    while stop > start && a[stop - 1].is_whitespace() {
        stop -= 1;
    }
    let indent = a.iter().take_while(|c| c.is_whitespace()).count();
    let shared = start.saturating_sub(indent) + (a.len() - stop);
    if shared == 0 || start == stop {
        return unchanged(text);
    }
    let run = |r: &[char], changed: bool| CcCompDiffSegment {
        text: r.iter().collect(),
        changed,
    };
    let mut out = Vec::new();
    if start > 0 {
        out.push(run(&a[..start], false));
    }
    out.push(run(&a[start..stop], true));
    if stop < a.len() {
        out.push(run(&a[stop..], false));
    }
    out
}

/// The file line where `new_lines` begins, read from an edit result's `cat -n` excerpt
/// (`    41\ttext` or `    41→text`). Matches up to three lines so a common first line like
/// `}` doesn't land on the wrong spot.
fn find_start_line(result: &str, new_lines: &[&str]) -> Option<i64> {
    let numbered: Vec<(i64, &str)> = result
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            let digits = trimmed.find(|c: char| !c.is_ascii_digit())?;
            if digits == 0 {
                return None;
            }
            let rest = &trimmed[digits..];
            let text = rest.strip_prefix('\t').or_else(|| rest.strip_prefix('→'))?;
            Some((trimmed[..digits].parse().ok()?, text))
        })
        .collect();
    let want = new_lines.len().min(3);
    if want == 0 {
        return None;
    }
    numbered.windows(want).find_map(|w| {
        let contiguous = w.windows(2).all(|p| p[1].0 == p[0].0 + 1);
        let matches = w.iter().zip(new_lines).all(|((_, t), n)| t == n);
        (contiguous && matches).then_some(w[0].0)
    })
}

fn relative_path(path: &str, workspace: Option<&str>) -> String {
    let Some(ws) = workspace else {
        return path.to_string();
    };
    if ws.is_empty() {
        return path.to_string();
    }
    let root = if ws.ends_with('/') {
        ws.to_string()
    } else {
        format!("{ws}/")
    };
    path.strip_prefix(&root).unwrap_or(path).to_string()
}

fn capitalize_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if new_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                new_word = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_runs_skip_chat_and_put_held_first() {
        let runs = vec![
            CcCompActivityRunInput {
                id: "old".to_string(),
                state: "running".to_string(),
                purpose: "ticket".to_string(),
                wait_reason: None,
                started_at: "2026-12-01T09:00:00Z".to_string(),
            },
            CcCompActivityRunInput {
                id: "new".to_string(),
                state: "running".to_string(),
                purpose: "ticket".to_string(),
                wait_reason: None,
                started_at: "2026-12-01T11:00:00Z".to_string(),
            },
            CcCompActivityRunInput {
                id: "held".to_string(),
                state: "waiting".to_string(),
                purpose: "ticket".to_string(),
                wait_reason: Some("approval".to_string()),
                started_at: "2026-12-01T08:00:00Z".to_string(),
            },
            CcCompActivityRunInput {
                id: "delegating".to_string(),
                state: "waiting".to_string(),
                purpose: "ticket".to_string(),
                wait_reason: Some("delegation".to_string()),
                started_at: "2026-12-01T12:00:00Z".to_string(),
            },
            CcCompActivityRunInput {
                id: "chat".to_string(),
                state: "running".to_string(),
                purpose: "chat".to_string(),
                wait_reason: None,
                started_at: "2026-12-01T10:00:00Z".to_string(),
            },
            CcCompActivityRunInput {
                id: "done".to_string(),
                state: "completed".to_string(),
                purpose: "ticket".to_string(),
                wait_reason: None,
                started_at: "2026-12-01T10:00:00Z".to_string(),
            },
        ];
        let indices = cc_comp_activity_live_run_indices(runs.clone());
        let ids: Vec<&str> = indices
            .iter()
            .map(|&i| runs[i as usize].id.as_str())
            .collect();
        assert_eq!(ids, vec!["held", "delegating", "new", "old"]);
    }

    #[test]
    fn controls_and_state_labels() {
        assert_eq!(
            cc_comp_activity_controls("running".to_string(), "ticket".to_string(), None),
            vec!["pause", "cancel"]
        );
        assert_eq!(
            cc_comp_activity_controls("paused".to_string(), "ticket".to_string(), None),
            vec!["resume", "cancel"]
        );
        assert_eq!(
            cc_comp_activity_controls(
                "waiting".to_string(),
                "ticket".to_string(),
                Some("checks".to_string())
            ),
            vec!["cancel"]
        );
        assert_eq!(
            cc_comp_activity_controls("running".to_string(), "chat".to_string(), None),
            vec!["cancel"]
        );
        assert!(
            cc_comp_activity_controls("completed".to_string(), "ticket".to_string(), None)
                .is_empty()
        );

        assert_eq!(
            cc_comp_activity_state_label("waiting".to_string(), Some("human_reply".to_string())),
            "Waiting for your reply"
        );
        assert_eq!(
            cc_comp_activity_state_label("waiting_for_quota".to_string(), None),
            "Waiting for quota"
        );
        assert_eq!(
            cc_comp_activity_state_label("running".to_string(), None),
            "Running"
        );
    }

    #[test]
    fn fold_files_counts_edits_writes_and_reads() {
        let events = vec![
            CcCompRunFileEventInput {
                event_type: "tool_call".to_string(),
                payload_json: serde_json::json!({
                    "tool": "Read",
                    "input": { "file_path": "/work/repo/README.md" }
                })
                .to_string(),
            },
            CcCompRunFileEventInput {
                event_type: "tool_call".to_string(),
                payload_json: serde_json::json!({
                    "tool": "Edit",
                    "input": { "file_path": "/work/repo/src/app.swift", "old_string": "a\nb\nc", "new_string": "a\nB\nc\nd" }
                })
                .to_string(),
            },
            CcCompRunFileEventInput {
                event_type: "tool_call".to_string(),
                payload_json: serde_json::json!({
                    "tool": "Write",
                    "input": { "file_path": "/work/repo/new.txt", "content": "one\ntwo\n" }
                })
                .to_string(),
            },
            CcCompRunFileEventInput {
                event_type: "tool_call".to_string(),
                payload_json: serde_json::json!({
                    "tool": "mcp__vesper__Edit",
                    "input": { "file_path": "/work/repo/src/app.swift", "old_string": "x", "new_string": "y" }
                })
                .to_string(),
            },
            CcCompRunFileEventInput {
                event_type: "tool_call".to_string(),
                payload_json: serde_json::json!({
                    "tool": "Bash",
                    "input": { "command": "ls" }
                })
                .to_string(),
            },
        ];

        let files =
            cc_comp_activity_fold_files(events.clone(), Some("/work/repo".to_string()), false);
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["src/app.swift", "new.txt", "README.md"]);
        assert_eq!(files[0].writes, 2);
        // `b` -> `B` and a new `d` (the unchanged `c` between them isn't counted), plus `x` -> `y`.
        assert_eq!(files[0].additions, 3);
        assert_eq!(files[0].deletions, 2);
        assert!(
            files[0].hunks.is_empty(),
            "include_hunks=false skips hunk building"
        );
        assert_eq!(files[1].additions, 2);
        assert!(files[1].is_new_file);
        assert!(files[1].hunks.is_empty());
        assert_eq!(files[2].writes, 0);
        assert_eq!(files[2].reads, 1);

        let with_hunks = cc_comp_activity_fold_files(events, Some("/work/repo".to_string()), true);
        assert_eq!(with_hunks[0].additions, files[0].additions);
        assert_eq!(with_hunks[0].deletions, files[0].deletions);
        assert!(!with_hunks[0].hunks.is_empty());
        assert!(!with_hunks[1].hunks.is_empty());
    }

    fn ev(kind: &str, payload: serde_json::Value) -> CcCompRunFileEventInput {
        CcCompRunFileEventInput {
            event_type: kind.to_string(),
            payload_json: payload.to_string(),
        }
    }

    fn line_text(line: &CcCompDiffLine) -> String {
        line.segments.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn fold_files_builds_numbered_hunks_from_edit_results() {
        let events = vec![
            ev(
                "tool_call",
                serde_json::json!({
                    "id": "t1", "tool": "Edit",
                    "input": {
                        "file_path": "/w/src/lease.rs",
                        "old_string": "fn renew() {\n    if expires < now {\n        return;\n    }",
                        "new_string": "fn renew() {\n    if expires <= now {\n        return;\n    }\n    count += 1;"
                    }
                }),
            ),
            ev(
                "tool_result",
                serde_json::json!({
                    "id": "t1", "tool": "Edit",
                    "output": "The file has been updated. Here's the result of running `cat -n`:\n    40\t// renew\n    41\tfn renew() {\n    42\t    if expires <= now {\n    43\t        return;\n    44\t    }\n    45\t    count += 1;"
                }),
            ),
        ];
        let files = cc_comp_activity_fold_files(events, Some("/w".to_string()), true);
        assert_eq!(files[0].path, "src/lease.rs");
        assert!(!files[0].is_new_file);
        let hunk = &files[0].hunks[0];
        let shape: Vec<(CcCompDiffLineKind, Option<i64>, String)> = hunk
            .lines
            .iter()
            .map(|l| (l.kind, l.line_number, line_text(l)))
            .collect();
        use CcCompDiffLineKind::*;
        assert_eq!(
            shape,
            vec![
                (Context, Some(41), "fn renew() {".to_string()),
                (Removed, Some(42), "    if expires < now {".to_string()),
                (Added, Some(42), "    if expires <= now {".to_string()),
                (Context, Some(43), "        return;".to_string()),
                (Context, Some(44), "    }".to_string()),
                (Added, Some(45), "    count += 1;".to_string()),
            ]
        );
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        let marked = |l: &CcCompDiffLine| -> Vec<String> {
            l.segments
                .iter()
                .filter(|s| s.changed)
                .map(|s| s.text.clone())
                .collect()
        };
        // `<` -> `<=` only inserts, so the removed line has nothing to mark.
        assert!(marked(&hunk.lines[1]).is_empty());
        assert_eq!(marked(&hunk.lines[2]), vec!["=".to_string()]);
    }

    #[test]
    fn edit_hunks_without_result_have_no_line_numbers() {
        let (_, _, hunks) = edit_diff("a\nold\nc", "a\nnew\nc", None, true);
        assert_eq!(hunks.len(), 1);
        assert!(hunks[0].lines.iter().all(|l| l.line_number.is_none()));
        let kinds: Vec<CcCompDiffLineKind> = hunks[0].lines.iter().map(|l| l.kind).collect();
        use CcCompDiffLineKind::*;
        assert_eq!(kinds, vec![Context, Removed, Added, Context]);
        assert!(edit_diff("same", "same", None, true).2.is_empty());
    }

    #[test]
    fn edit_hunks_split_far_apart_changes() {
        let old = "a\nb\nc\nd\ne\nf\ng";
        let new = "A\nb\nc\nd\ne\nf\nG";
        let (a, d, hunks) = edit_diff(old, new, None, true);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].lines.len(), 3, "-a +A and one line of context");
        assert_eq!(hunks[1].lines.len(), 3);
        assert_eq!((a, d), (2, 2));
        let (a_no_hunks, d_no_hunks, empty_hunks) = edit_diff(old, new, None, false);
        assert_eq!((a_no_hunks, d_no_hunks), (2, 2));
        assert!(empty_hunks.is_empty());
    }

    #[test]
    fn unrelated_lines_are_not_word_marked() {
        let (_, _, hunks) = edit_diff(
            "    return Err(Expired);",
            "    tracing::debug!(\"near expiry\");\n    return Err(Expired);",
            None,
            true,
        );
        let lines = &hunks[0].lines;
        assert!(lines.iter().all(|l| l.segments.iter().all(|s| !s.changed)));
        assert_eq!(
            pair_similar(
                &["store.save(&l)?;"],
                &["count += 1;", "store.save(&l).await?;"]
            ),
            vec![(0, 1)]
        );
    }

    #[test]
    fn write_hunk_is_new_file_and_capped() {
        let content: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        let events = vec![ev(
            "tool_call",
            serde_json::json!({ "id": "w", "tool": "Write", "input": { "file_path": "/w/n.md", "content": content } }),
        )];
        let files = cc_comp_activity_fold_files(events, Some("/w".to_string()), true);
        assert!(files[0].is_new_file);
        let hunk = &files[0].hunks[0];
        assert_eq!(hunk.lines.len(), HUNK_LINE_CAP);
        assert_eq!(hunk.omitted_lines, 100 - HUNK_LINE_CAP as i64);
        assert_eq!(hunk.lines[0].line_number, Some(1));
        assert_eq!(line_text(&hunk.lines[0]), "line 1");
    }

    #[test]
    fn large_edit_caps_hunk_lines_and_keeps_exact_counts() {
        let old: String = (1..=120).map(|i| format!("old line {i}\n")).collect();
        let new: String = (1..=130).map(|i| format!("new line {i}\n")).collect();
        let (a, d, hunks) = edit_diff(&old, &new, None, true);
        assert_eq!((a, d), (130, 120));
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines.len(), HUNK_LINE_CAP);
        assert_eq!(hunks[0].omitted_lines, (120 + 130 - HUNK_LINE_CAP) as i64);
    }

    #[test]
    fn word_segments_mark_whole_changed_words() {
        let segs = word_segments("store.save(&lease)?;", "store.save(&lease).await?;");
        assert_eq!(
            segs.len(),
            1,
            "a pure insertion leaves nothing to mark on the shorter line"
        );
        let segs = word_segments("let ttl = LEASE_TTL;", "let ttl = LEASE_GRACE;");
        let changed: Vec<&str> = segs
            .iter()
            .filter(|s| s.changed)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(changed, vec!["LEASE_TTL"]);
        assert!(
            !word_segments("    foo", "    bar")
                .iter()
                .any(|s| s.changed)
        );
    }

    #[test]
    fn find_start_line_reads_tab_and_arrow_excerpts() {
        assert_eq!(
            find_start_line("  9\tx\n 10\ty\n 11\tz", &["y", "z"]),
            Some(10)
        );
        assert_eq!(find_start_line("     7→a\n     8→b", &["a", "b"]), Some(7));
        assert_eq!(find_start_line("no numbers here", &["a"]), None);
    }

    #[test]
    fn upcoming_scheduled_skips_disabled_and_past() {
        let now = parse_rfc3339_epoch_secs("2026-12-01T12:00:00Z").unwrap();
        let tasks = vec![
            CcCompActivityScheduledTaskInput {
                enabled: true,
                next_run_at: Some("2026-12-02T09:00:00Z".to_string()),
            },
            CcCompActivityScheduledTaskInput {
                enabled: true,
                next_run_at: Some("2026-12-01T13:00:00Z".to_string()),
            },
            CcCompActivityScheduledTaskInput {
                enabled: false,
                next_run_at: Some("2026-12-01T12:30:00Z".to_string()),
            },
            CcCompActivityScheduledTaskInput {
                enabled: true,
                next_run_at: Some("2026-12-01T11:00:00Z".to_string()),
            },
            CcCompActivityScheduledTaskInput {
                enabled: true,
                next_run_at: None,
            },
        ];
        assert_eq!(
            cc_comp_activity_upcoming_scheduled_indices(tasks, now, 3),
            vec![1, 0]
        );
    }
}
