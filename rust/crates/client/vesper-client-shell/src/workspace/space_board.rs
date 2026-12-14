//! Space hub work board bucketing, sorting, status pills, meta formatting, and budget summaries
//! (`SpaceBoardLogic.swift`).

use crate::nav::api_date::sh_nav_parse_rfc3339;
use crate::workspace::space_coordinator::{
    sh_ws_space_coord_budget_label, sh_ws_space_coord_budget_paused_reason_label,
};
use crate::workspace::spaces::{ShWsSpaceBranchStatusInput, sh_ws_spaces_branch_status_label};
use std::collections::{HashMap, HashSet};

pub const DONE_WINDOW_SECONDS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardStatus {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardAttentionStatus {
    pub label: String,
    pub tone: String,
    pub priority: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardChatInput {
    pub id: String,
    pub title: String,
    pub state: String,
    pub unread: i64,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub preview: Option<String>,
    pub error: Option<String>,
    pub work_branches: Vec<String>,
    pub last_message_at: Option<String>,
    pub updated_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardThreadInput {
    pub chat_id: String,
    pub title: String,
    pub persona_id: Option<String>,
    pub persona_name: Option<String>,
    pub chat_state: String,
    pub coordinator_state: String,
    pub branches: Vec<String>,
    pub pr_number: Option<i64>,
    pub pr_state: Option<String>,
    pub digest_summary: Option<String>,
    pub resolution_note: Option<String>,
    pub brief: Option<String>,
    pub files_changed_count: i64,
    pub pending_approvals: i64,
    pub budget_paused_reason: Option<String>,
    pub tokens_used: i64,
    pub token_budget_cap: Option<i64>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardBranchInput {
    pub chat_id: String,
    pub branch: String,
    pub active: bool,
    pub pr_number: Option<i64>,
    pub pr_state: Option<String>,
    pub push_state: Option<String>,
    pub has_pr_url: bool,
    pub live: bool,
    pub dirty: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardInboxInput {
    pub id: String,
    pub kind: String,
    pub chat_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub created_at: String,
    pub needs_you: bool,
    pub read: bool,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardTaskInput {
    pub id: String,
    pub done: bool,
    pub position: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardRow {
    pub chat_id: String,
    pub section: String,
    pub title: String,
    pub persona_id: Option<String>,
    pub persona_name: String,
    pub running: bool,
    pub status_label: String,
    pub status_tone: String,
    pub meta: String,
    pub timestamp: String,
    pub budget_paused: bool,
    pub priority: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardOutput {
    pub waiting_on_you: Vec<ShWsSpaceBoardRow>,
    pub working: Vec<ShWsSpaceBoardRow>,
    pub ready_for_review: Vec<ShWsSpaceBoardRow>,
    pub done_this_week: Vec<ShWsSpaceBoardRow>,
    pub backlog_task_ids: Vec<String>,
    pub done_task_ids: Vec<String>,
    pub conversation_chat_ids: Vec<String>,
    pub unlinked_attention_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceBoardBudgetSummary {
    pub used: i64,
    pub cap: Option<i64>,
}

#[uniffi::export]
pub fn sh_ws_space_board_first_line(text: Option<String>) -> Option<String> {
    let text = text?;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn kind_fallback_label(kind: &str) -> &'static str {
    match kind {
        "approval" => "Approval",
        "question" => "Question",
        "blocked" => "Failed",
        "stalled" => "Stalled",
        "pr_ci_failed" => "CI failed",
        "pr_review_comments" => "Review comments",
        "mockup" => "Mockup",
        "planning" => "Proposal",
        "review" => "Review",
        "dispatch" => "Dispatch",
        "mention" => "Mention",
        "suggestion" => "Wiki edit",
        "workflow_gate" => "Workflow gate",
        "scheduled" => "Scheduled",
        "connector_approval" => "Connector",
        "secret_approval" => "Secret",
        "vm_dep_approval" => "VM Deps",
        "secret_expiring" => "Expiring",
        "budget_paused" => "Budget paused",
        "goal_paused" => "Goal paused",
        "space_memory_proposal" => "Space memory",
        "skill_proposal" => "Learned skill",
        "merged" => "Merged",
        "pr_approved" => "Approved",
        _ => "Needs you",
    }
}

#[uniffi::export]
pub fn sh_ws_space_board_attention_status(kind: String) -> ShWsSpaceBoardAttentionStatus {
    match kind.as_str() {
        "approval" | "connector_approval" | "secret_approval" | "vm_dep_approval" => {
            ShWsSpaceBoardAttentionStatus {
                label: "Approval".into(),
                tone: "waiting".into(),
                priority: 1,
            }
        }
        "question" => ShWsSpaceBoardAttentionStatus {
            label: "Question".into(),
            tone: "waiting".into(),
            priority: 2,
        },
        "blocked" => ShWsSpaceBoardAttentionStatus {
            label: "Failed".into(),
            tone: "failed".into(),
            priority: 3,
        },
        "pr_ci_failed" => ShWsSpaceBoardAttentionStatus {
            label: "CI failed".into(),
            tone: "failed".into(),
            priority: 3,
        },
        "stalled" => ShWsSpaceBoardAttentionStatus {
            label: "Stalled".into(),
            tone: "waiting".into(),
            priority: 4,
        },
        "pr_review_comments" => ShWsSpaceBoardAttentionStatus {
            label: "Comments".into(),
            tone: "waiting".into(),
            priority: 4,
        },
        other => ShWsSpaceBoardAttentionStatus {
            label: kind_fallback_label(other).into(),
            tone: "waiting".into(),
            priority: 4,
        },
    }
}

#[uniffi::export]
pub fn sh_ws_space_board_meta_line(
    lead: Option<String>,
    branch: Option<String>,
    pr_number: Option<i64>,
    pending_approvals: i64,
    files_changed: i64,
    fallback: Option<String>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(l) = sh_ws_space_board_first_line(lead) {
        parts.push(l);
    }
    if let Some(n) = pr_number {
        if n > 0 {
            parts.push(format!("PR #{n}"));
        } else if let Some(b) = sh_ws_space_board_first_line(branch) {
            parts.push(b);
        }
    } else if let Some(b) = sh_ws_space_board_first_line(branch) {
        parts.push(b);
    }
    if pending_approvals > 0 {
        parts.push(format!(
            "{pending_approvals} approval{} pending",
            if pending_approvals == 1 { "" } else { "s" }
        ));
    }
    if files_changed > 0 {
        parts.push(format!(
            "{files_changed} file{} changed",
            if files_changed == 1 { "" } else { "s" }
        ));
    }
    if parts.is_empty()
        && let Some(fb) = sh_ws_space_board_first_line(fallback)
    {
        parts.push(fb);
    }
    parts.join(" \u{00B7} ")
}

#[uniffi::export]
pub fn sh_ws_space_board_conversation_meta(
    persona_name: Option<String>,
    preview: Option<String>,
    is_coordinator: bool,
) -> String {
    let persona = if is_coordinator {
        "Coordinator".to_string()
    } else {
        persona_name.unwrap_or_else(|| "Assistant".to_string())
    };
    let line = sh_ws_space_board_first_line(preview).unwrap_or_else(|| "No replies yet".into());
    format!("{persona} \u{00B7} {line}")
}

fn repo_name_from_url(url: &str) -> String {
    let out = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))
        .unwrap_or(url);
    out.strip_suffix(".git").unwrap_or(out).to_string()
}

#[uniffi::export]
pub fn sh_ws_space_board_header_subtitle(
    description: String,
    repo_urls: Vec<String>,
    persona_name: Option<String>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(d) = sh_ws_space_board_first_line(Some(description)) {
        parts.push(d);
    }
    if !repo_urls.is_empty() {
        let names: Vec<String> = repo_urls.iter().map(|u| repo_name_from_url(u)).collect();
        parts.push(names.join(", "));
    }
    parts.push(
        sh_ws_space_board_first_line(persona_name).unwrap_or_else(|| "Default persona".into()),
    );
    parts.join(" \u{00B7} ")
}

#[uniffi::export]
pub fn sh_ws_space_board_open_pr_count(branches: Vec<ShWsSpaceBoardBranchInput>) -> i64 {
    branches
        .iter()
        .filter(|b| b.active && matches!(b.pr_state.as_deref(), Some("open") | Some("draft")))
        .count() as i64
}

#[uniffi::export]
pub fn sh_ws_space_board_budget_summary(
    threads: Vec<ShWsSpaceBoardThreadInput>,
) -> Option<ShWsSpaceBoardBudgetSummary> {
    let active: Vec<&ShWsSpaceBoardThreadInput> = threads
        .iter()
        .filter(|t| t.coordinator_state != "resolved")
        .collect();
    if active.is_empty() {
        return None;
    }
    let used: i64 = active.iter().map(|t| t.tokens_used.max(0)).sum();
    let caps: Vec<i64> = active
        .iter()
        .filter_map(|t| t.token_budget_cap.filter(|&c| c > 0))
        .collect();
    let cap = if caps.len() == active.len() {
        Some(caps.into_iter().sum())
    } else {
        None
    };
    Some(ShWsSpaceBoardBudgetSummary { used, cap })
}

fn newest_first_cmp(a_time: &str, a_id: &str, b_time: &str, b_id: &str) -> std::cmp::Ordering {
    let ta = sh_nav_parse_rfc3339(a_time.to_string()).unwrap_or(f64::NEG_INFINITY);
    let tb = sh_nav_parse_rfc3339(b_time.to_string()).unwrap_or(f64::NEG_INFINITY);
    if ta != tb {
        tb.total_cmp(&ta)
    } else {
        a_id.cmp(b_id)
    }
}

fn within_done_window(iso: &str, now_epoch: f64) -> bool {
    let Some(ts) = sh_nav_parse_rfc3339(iso.to_string()) else {
        return false;
    };
    (now_epoch - ts) <= DONE_WINDOW_SECONDS
}

fn pr_status(state: &str) -> (&'static str, &'static str) {
    match state {
        "draft" => ("Draft PR", "review"),
        "merged" => ("Merged", "done"),
        "closed" => ("PR closed", "neutral"),
        _ => ("PR open", "review"),
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn sh_ws_space_board_build(
    chats: Vec<ShWsSpaceBoardChatInput>,
    threads: Vec<ShWsSpaceBoardThreadInput>,
    branches: Vec<ShWsSpaceBoardBranchInput>,
    inbox: Vec<ShWsSpaceBoardInboxInput>,
    tasks: Vec<ShWsSpaceBoardTaskInput>,
    coordinator_chat_id: Option<String>,
    now_epoch: f64,
) -> ShWsSpaceBoardOutput {
    let coordinator_id = coordinator_chat_id.filter(|s| !s.is_empty());

    let mut chats_by_id: HashMap<&str, &ShWsSpaceBoardChatInput> = HashMap::new();
    for c in &chats {
        chats_by_id.entry(c.id.as_str()).or_insert(c);
    }
    let mut threads_by_id: HashMap<&str, &ShWsSpaceBoardThreadInput> = HashMap::new();
    for t in &threads {
        threads_by_id.entry(t.chat_id.as_str()).or_insert(t);
    }
    let mut branches_by_chat: HashMap<&str, Vec<&ShWsSpaceBoardBranchInput>> = HashMap::new();
    for b in &branches {
        branches_by_chat
            .entry(b.chat_id.as_str())
            .or_default()
            .push(b);
    }

    let attention: Vec<&ShWsSpaceBoardInboxInput> = inbox
        .iter()
        .filter(|it| {
            !it.resolved
                && !it.read
                && it.needs_you
                && it.kind != "budget_paused"
                && it.kind != "space_memory_proposal"
        })
        .collect();

    let mut attention_by_chat: HashMap<&str, &ShWsSpaceBoardInboxInput> = HashMap::new();
    for &it in &attention {
        if let Some(ref cid) = it.chat_id {
            if cid.is_empty() {
                continue;
            }
            attention_by_chat
                .entry(cid.as_str())
                .and_modify(|cur| {
                    let pa = sh_ws_space_board_attention_status(it.kind.clone()).priority;
                    let pb = sh_ws_space_board_attention_status(cur.kind.clone()).priority;
                    let better = if pa != pb {
                        pa < pb
                    } else {
                        newest_first_cmp(&it.created_at, &it.id, &cur.created_at, &cur.id)
                            == std::cmp::Ordering::Less
                    };
                    if better {
                        *cur = it;
                    }
                })
                .or_insert(it);
        }
    }

    let mut candidate_ids: Vec<&str> = Vec::with_capacity(threads.len() + chats.len());
    for t in &threads {
        candidate_ids.push(t.chat_id.as_str());
    }
    for c in &chats {
        candidate_ids.push(c.id.as_str());
    }

    let mut waiting_on_you = Vec::new();
    let mut working = Vec::new();
    let mut ready_for_review = Vec::new();
    let mut done_this_week = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();

    for &chat_id in &candidate_ids {
        if !seen.insert(chat_id) {
            continue;
        }
        if coordinator_id.as_deref() == Some(chat_id) && !attention_by_chat.contains_key(chat_id) {
            continue;
        }
        let chat = chats_by_id.get(chat_id).copied();
        let thread = threads_by_id.get(chat_id).copied();
        let chat_branches = branches_by_chat
            .get(chat_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let att = attention_by_chat.get(chat_id).copied();

        if let Some(row) = classify_row(chat_id, chat, thread, chat_branches, att, now_epoch) {
            match row.section.as_str() {
                "waitingOnYou" => waiting_on_you.push(row),
                "working" => working.push(row),
                "readyForReview" => ready_for_review.push(row),
                "done" => done_this_week.push(row),
                _ => {}
            }
        }
    }

    waiting_on_you.sort_by(|a, b| {
        if a.priority != b.priority {
            a.priority.cmp(&b.priority)
        } else {
            newest_first_cmp(&a.timestamp, &a.chat_id, &b.timestamp, &b.chat_id)
        }
    });
    working.sort_by(|a, b| newest_first_cmp(&a.timestamp, &a.chat_id, &b.timestamp, &b.chat_id));
    ready_for_review
        .sort_by(|a, b| newest_first_cmp(&a.timestamp, &a.chat_id, &b.timestamp, &b.chat_id));
    done_this_week
        .sort_by(|a, b| newest_first_cmp(&a.timestamp, &a.chat_id, &b.timestamp, &b.chat_id));

    let known_ids: HashSet<&str> = candidate_ids.into_iter().collect();
    let mut unlinked: Vec<&ShWsSpaceBoardInboxInput> = attention
        .into_iter()
        .filter(|it| match it.chat_id.as_deref() {
            Some(cid) if !cid.is_empty() => !known_ids.contains(cid),
            _ => true,
        })
        .collect();
    unlinked.sort_by(|a, b| newest_first_cmp(&a.created_at, &a.id, &b.created_at, &b.id));
    let unlinked_attention_ids = unlinked.into_iter().map(|i| i.id.clone()).collect();

    let mut backlog: Vec<&ShWsSpaceBoardTaskInput> = tasks.iter().filter(|t| !t.done).collect();
    backlog.sort_by(|a, b| {
        if a.position != b.position {
            a.position.cmp(&b.position)
        } else {
            a.id.cmp(&b.id)
        }
    });
    let backlog_task_ids = backlog.into_iter().map(|t| t.id.clone()).collect();

    let mut done_tasks: Vec<&ShWsSpaceBoardTaskInput> = tasks
        .iter()
        .filter(|t| t.done && within_done_window(&t.updated_at, now_epoch))
        .collect();
    done_tasks.sort_by(|a, b| newest_first_cmp(&a.updated_at, &a.id, &b.updated_at, &b.id));
    let done_task_ids = done_tasks.into_iter().map(|t| t.id.clone()).collect();

    let mut bucketed: HashSet<&str> = HashSet::new();
    for r in waiting_on_you
        .iter()
        .chain(working.iter())
        .chain(ready_for_review.iter())
        .chain(done_this_week.iter())
    {
        bucketed.insert(r.chat_id.as_str());
    }

    let mut leftover: Vec<(&ShWsSpaceBoardChatInput, f64)> = chats
        .iter()
        .filter(|c| !bucketed.contains(c.id.as_str()))
        .map(|c| {
            let ts = c.last_message_at.as_deref().unwrap_or(&c.created_at);
            let epoch = sh_nav_parse_rfc3339(ts.to_string()).unwrap_or(f64::NEG_INFINITY);
            (c, epoch)
        })
        .collect();
    leftover.sort_by(|(_, ta), (_, tb)| tb.total_cmp(ta));

    let mut conversation_chat_ids: Vec<String> = Vec::with_capacity(leftover.len());
    for (c, _) in &leftover {
        if coordinator_id.as_deref() == Some(c.id.as_str()) {
            conversation_chat_ids.push(c.id.clone());
        }
    }
    for (c, _) in &leftover {
        if coordinator_id.as_deref() != Some(c.id.as_str()) {
            conversation_chat_ids.push(c.id.clone());
        }
    }

    ShWsSpaceBoardOutput {
        waiting_on_you,
        working,
        ready_for_review,
        done_this_week,
        backlog_task_ids,
        done_task_ids,
        conversation_chat_ids,
        unlinked_attention_ids,
    }
}

fn classify_row(
    chat_id: &str,
    chat: Option<&ShWsSpaceBoardChatInput>,
    thread: Option<&ShWsSpaceBoardThreadInput>,
    branches: &[&ShWsSpaceBoardBranchInput],
    attention: Option<&ShWsSpaceBoardInboxInput>,
    now_epoch: f64,
) -> Option<ShWsSpaceBoardRow> {
    let raw_title = thread
        .map(|t| t.title.as_str())
        .or_else(|| chat.map(|c| c.title.as_str()))
        .unwrap_or("");
    let title = if raw_title.trim().is_empty() {
        "Untitled chat".to_string()
    } else {
        raw_title.trim().to_string()
    };
    let persona_id = thread
        .and_then(|t| t.persona_id.clone())
        .or_else(|| chat.and_then(|c| c.persona_id.clone()));
    let persona_name = thread
        .and_then(|t| t.persona_name.clone())
        .or_else(|| chat.and_then(|c| c.persona_name.clone()))
        .unwrap_or_else(|| "Assistant".to_string());
    let running = thread
        .map(|t| t.chat_state == "running")
        .or_else(|| chat.map(|c| c.state == "running"))
        .unwrap_or(false);

    let mut active_branches: Vec<&ShWsSpaceBoardBranchInput> =
        branches.iter().copied().filter(|b| b.active).collect();
    active_branches
        .sort_by(|a, b| newest_first_cmp(&a.updated_at, &a.branch, &b.updated_at, &b.branch));

    let pr: Option<(Option<i64>, String)> = if let Some(t) = thread {
        if let Some(n) = t.pr_number {
            if n > 0 {
                Some((Some(n), t.pr_state.clone().unwrap_or_else(|| "open".into())))
            } else {
                active_branches
                    .iter()
                    .find(|b| b.pr_state.is_some() || b.pr_number.is_some())
                    .map(|b| {
                        (
                            b.pr_number,
                            b.pr_state.clone().unwrap_or_else(|| "open".into()),
                        )
                    })
            }
        } else {
            active_branches
                .iter()
                .find(|b| b.pr_state.is_some() || b.pr_number.is_some())
                .map(|b| {
                    (
                        b.pr_number,
                        b.pr_state.clone().unwrap_or_else(|| "open".into()),
                    )
                })
        }
    } else {
        active_branches
            .iter()
            .find(|b| b.pr_state.is_some() || b.pr_number.is_some())
            .map(|b| {
                (
                    b.pr_number,
                    b.pr_state.clone().unwrap_or_else(|| "open".into()),
                )
            })
    };

    let branch_name = thread
        .and_then(|t| t.branches.iter().find(|b| !b.is_empty()).cloned())
        .or_else(|| active_branches.first().map(|b| b.branch.clone()))
        .or_else(|| {
            chat.and_then(|c| {
                c.work_branches
                    .iter()
                    .rev()
                    .find(|b| !b.is_empty())
                    .cloned()
            })
        });

    let fallback = sh_ws_space_board_first_line(thread.and_then(|t| t.digest_summary.clone()))
        .or_else(|| sh_ws_space_board_first_line(thread.and_then(|t| t.resolution_note.clone())))
        .or_else(|| sh_ws_space_board_first_line(thread.and_then(|t| t.brief.clone())))
        .or_else(|| sh_ws_space_board_first_line(chat.and_then(|c| c.preview.clone())));

    let files_changed = thread.map(|t| t.files_changed_count).unwrap_or(0);
    let approvals = thread.map(|t| t.pending_approvals).unwrap_or(0);
    let chat_timestamp = thread
        .map(|t| t.updated_at.clone())
        .or_else(|| {
            chat.map(|c| {
                c.last_message_at
                    .clone()
                    .unwrap_or_else(|| c.updated_at.clone())
            })
        })
        .unwrap_or_default();

    let make_row = |section: &str,
                    status_label: String,
                    status_tone: &str,
                    lead: Option<String>,
                    timestamp: Option<String>,
                    budget_paused: bool,
                    priority: i64|
     -> ShWsSpaceBoardRow {
        ShWsSpaceBoardRow {
            chat_id: chat_id.to_string(),
            section: section.to_string(),
            title: title.clone(),
            persona_id: persona_id.clone(),
            persona_name: persona_name.clone(),
            running,
            status_label,
            status_tone: status_tone.to_string(),
            meta: sh_ws_space_board_meta_line(
                lead,
                branch_name.clone(),
                pr.as_ref().and_then(|p| p.0),
                approvals,
                files_changed,
                fallback.clone(),
            ),
            timestamp: timestamp.unwrap_or_else(|| chat_timestamp.clone()),
            budget_paused,
            priority,
        }
    };

    if let Some(att) = attention {
        let st = sh_ws_space_board_attention_status(att.kind.clone());
        let lead = if att.kind == "question" {
            sh_ws_space_board_first_line(Some(att.summary.clone()))
                .or_else(|| sh_ws_space_board_first_line(Some(att.title.clone())))
        } else {
            sh_ws_space_board_first_line(Some(att.title.clone()))
                .or_else(|| sh_ws_space_board_first_line(Some(att.summary.clone())))
        };
        return Some(make_row(
            "waitingOnYou",
            st.label,
            &st.tone,
            lead,
            Some(att.created_at.clone()),
            false,
            st.priority,
        ));
    }

    if let Some(t) = thread {
        return match t.coordinator_state.as_str() {
            "paused_budget" => Some(make_row(
                "waitingOnYou",
                sh_ws_space_coord_budget_paused_reason_label(t.budget_paused_reason.clone()),
                "waiting",
                Some(format!(
                    "Paused at {}",
                    sh_ws_space_coord_budget_label(t.tokens_used, t.token_budget_cap)
                )),
                None,
                true,
                0,
            )),
            "waiting_on_you" => {
                if t.pending_approvals > 0 {
                    Some(make_row(
                        "waitingOnYou",
                        "Approval".into(),
                        "waiting",
                        None,
                        None,
                        false,
                        1,
                    ))
                } else {
                    Some(make_row(
                        "waitingOnYou",
                        "Needs you".into(),
                        "waiting",
                        None,
                        None,
                        false,
                        5,
                    ))
                }
            }
            "ready_for_review" => {
                let (lbl, tone) = pr
                    .as_ref()
                    .map(|p| pr_status(&p.1))
                    .unwrap_or(("Review", "review"));
                Some(make_row(
                    "readyForReview",
                    lbl.into(),
                    tone,
                    None,
                    None,
                    false,
                    0,
                ))
            }
            "resolved" => {
                if !within_done_window(&t.updated_at, now_epoch) {
                    return None;
                }
                let lbl = if pr.as_ref().map(|p| p.1.as_str()) == Some("merged") {
                    "Merged"
                } else {
                    "Resolved"
                };
                Some(make_row("done", lbl.into(), "done", None, None, false, 0))
            }
            _ => Some(make_row(
                "working",
                if running { "Running" } else { "Working" }.into(),
                "working",
                None,
                None,
                false,
                0,
            )),
        };
    }

    let c = chat?;
    if c.state == "running" {
        return Some(make_row(
            "working",
            "Running".into(),
            "working",
            None,
            None,
            false,
            0,
        ));
    }
    if c.state == "failed" {
        let lead = sh_ws_space_board_first_line(c.error.clone())
            .or_else(|| Some("Last turn failed".into()));
        return Some(make_row(
            "waitingOnYou",
            "Failed".into(),
            "failed",
            lead,
            None,
            false,
            3,
        ));
    }
    if let Some(pending) = active_branches
        .iter()
        .find(|b| matches!(b.push_state.as_deref(), Some("staging") | Some("pending")))
    {
        return Some(make_row(
            "waitingOnYou",
            "Approve push".into(),
            "waiting",
            Some("Asks to push".into()),
            Some(pending.updated_at.clone()),
            false,
            1,
        ));
    }
    if active_branches
        .iter()
        .any(|b| b.push_state.as_deref() == Some("failed"))
    {
        return Some(make_row(
            "waitingOnYou",
            "Push failed".into(),
            "failed",
            None,
            None,
            false,
            3,
        ));
    }
    if let Some((_, ref pr_st)) = pr
        && (pr_st == "open" || pr_st == "draft")
    {
        let (lbl, tone) = pr_status(pr_st);
        return Some(make_row(
            "readyForReview",
            lbl.into(),
            tone,
            None,
            None,
            false,
            0,
        ));
    }
    if c.unread > 0 {
        let lead = if c.unread == 1 {
            "1 new reply".to_string()
        } else {
            format!("{} new replies", c.unread)
        };
        return Some(make_row(
            "waitingOnYou",
            "New reply".into(),
            "waiting",
            Some(lead),
            None,
            false,
            6,
        ));
    }
    if let Some(b) = active_branches.first() {
        let lbl = sh_ws_spaces_branch_status_label(ShWsSpaceBranchStatusInput {
            active: b.active,
            pr_state: b.pr_state.clone(),
            push_state: b.push_state.clone(),
            has_pr_url: b.has_pr_url,
            live: b.live,
            dirty: b.dirty,
        });
        return Some(make_row(
            "readyForReview",
            lbl,
            "review",
            None,
            Some(b.updated_at.clone()),
            false,
            0,
        ));
    }

    let merged = branches
        .iter()
        .copied()
        .filter(|b| !b.active && b.pr_state.as_deref() == Some("merged"))
        .max_by(|a, b| {
            let ta = sh_nav_parse_rfc3339(a.updated_at.clone()).unwrap_or(f64::NEG_INFINITY);
            let tb = sh_nav_parse_rfc3339(b.updated_at.clone()).unwrap_or(f64::NEG_INFINITY);
            ta.total_cmp(&tb)
        });
    if let Some(m) = merged
        && within_done_window(&m.updated_at, now_epoch)
    {
        return Some(ShWsSpaceBoardRow {
            chat_id: chat_id.to_string(),
            section: "done".to_string(),
            title,
            persona_id,
            persona_name,
            running,
            status_label: "Merged".to_string(),
            status_tone: "done".to_string(),
            meta: sh_ws_space_board_meta_line(
                None,
                Some(m.branch.clone()),
                m.pr_number,
                0,
                0,
                fallback,
            ),
            timestamp: m.updated_at.clone(),
            budget_paused: false,
            priority: 0,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_line_and_header_subtitle() {
        assert_eq!(
            sh_ws_space_board_meta_line(
                Some("Asks to push".into()),
                Some("feat/push".into()),
                None,
                0,
                0,
                None
            ),
            "Asks to push \u{00B7} feat/push"
        );
        assert_eq!(
            sh_ws_space_board_meta_line(None, Some("feat/pr".into()), Some(42), 2, 3, None),
            "PR #42 \u{00B7} 2 approvals pending \u{00B7} 3 files changed"
        );
        assert_eq!(
            sh_ws_space_board_header_subtitle(
                "Core workspace".into(),
                vec!["https://github.com/acme/vesper.git".into()],
                Some("Ada".into())
            ),
            "Core workspace \u{00B7} acme/vesper \u{00B7} Ada"
        );
    }

    #[test]
    fn board_build_classifies_and_sorts() {
        let now = sh_nav_parse_rfc3339("2026-12-06T12:00:00Z".into()).unwrap();
        let board = sh_ws_space_board_build(
            vec![
                ShWsSpaceBoardChatInput {
                    id: "running".into(),
                    title: "Chat running".into(),
                    state: "running".into(),
                    unread: 0,
                    persona_id: Some("p-1".into()),
                    persona_name: Some("Judy".into()),
                    preview: None,
                    error: None,
                    work_branches: vec![],
                    last_message_at: Some("2026-12-06T10:00:00Z".into()),
                    updated_at: "2026-12-06T10:00:00Z".into(),
                    created_at: "2026-12-06T10:00:00Z".into(),
                },
                ShWsSpaceBoardChatInput {
                    id: "idle".into(),
                    title: "Chat idle".into(),
                    state: "idle".into(),
                    unread: 0,
                    persona_id: None,
                    persona_name: None,
                    preview: None,
                    error: None,
                    work_branches: vec![],
                    last_message_at: Some("2026-12-06T09:00:00Z".into()),
                    updated_at: "2026-12-06T09:00:00Z".into(),
                    created_at: "2026-12-06T09:00:00Z".into(),
                },
            ],
            vec![],
            vec![],
            vec![],
            vec![ShWsSpaceBoardTaskInput {
                id: "task-1".into(),
                done: false,
                position: 0,
                updated_at: "2026-12-05T00:00:00Z".into(),
            }],
            None,
            now,
        );
        assert_eq!(board.working.len(), 1);
        assert_eq!(board.working[0].chat_id, "running");
        assert_eq!(board.conversation_chat_ids, vec!["idle"]);
        assert_eq!(board.backlog_task_ids, vec!["task-1"]);
    }
}
