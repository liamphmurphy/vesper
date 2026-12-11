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
}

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
    }

    let mut order: Vec<String> = Vec::new();
    let mut tallies: HashMap<String, Tally> = HashMap::new();

    for event in events {
        if event.event_type != "tool_call" {
            continue;
        }
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&event.payload_json) else {
            continue;
        };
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
            tally.writes += 1;
            let (added, removed) = line_counts(&tool, &input);
            tally.additions += added;
            tally.deletions += removed;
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

fn line_counts(tool: &str, input: &serde_json::Value) -> (i64, i64) {
    match tool {
        "Edit" | "edit" => {
            let old = input
                .get("old_string")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let new = input
                .get("new_string")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            edit_diff_counts(old, new)
        }
        "MultiEdit" => {
            let Some(edits) = input.get("edits").and_then(|v| v.as_array()) else {
                return (0, 0);
            };
            edits.iter().fold((0, 0), |(acc_a, acc_d), edit| {
                let old = edit
                    .get("old_string")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let new = edit
                    .get("new_string")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (a, d) = edit_diff_counts(old, new);
                (acc_a + a, acc_d + d)
            })
        }
        "Write" | "write" => {
            let content = input.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if content.is_empty() {
                return (0, 0);
            }
            let mut lines: Vec<&str> = content.split('\n').collect();
            if lines.last() == Some(&"") {
                lines.pop();
            }
            (lines.len() as i64, 0)
        }
        _ => (0, 0),
    }
}

/// Mirrors `RunFilesLogic.synthesizeEditDiff`: trims common prefix and suffix lines,
/// returning `(additions, deletions)`.
fn edit_diff_counts(old_str: &str, new_str: &str) -> (i64, i64) {
    let old_lines = split_diff_lines(old_str);
    let new_lines = split_diff_lines(new_str);
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let deletions = (old_lines.len() - prefix - suffix) as i64;
    let additions = (new_lines.len() - prefix - suffix) as i64;
    (additions, deletions)
}

fn split_diff_lines(s: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = s.split('\n').collect();
    if lines.last() == Some(&"") && lines.len() > 1 {
        lines.pop();
    }
    lines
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

        let files = cc_comp_activity_fold_files(events, Some("/work/repo".to_string()));
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["src/app.swift", "new.txt", "README.md"]);
        assert_eq!(files[0].writes, 2);
        assert_eq!(files[0].additions, 4);
        assert_eq!(files[0].deletions, 3);
        assert_eq!(files[1].additions, 2);
        assert_eq!(files[2].writes, 0);
        assert_eq!(files[2].reads, 1);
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
