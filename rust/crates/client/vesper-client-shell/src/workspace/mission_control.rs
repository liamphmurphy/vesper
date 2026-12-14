//! Cross-space Mission Control cockpit logic: urgency lanes, live fleet, unified decision queue,
//! clear plan formatting, Mail Butler rule derivation, and API paths (`MissionControlLogic.swift`,
//! `MissionControlAPI.swift`).

use crate::nav::api_date::{sh_nav_parse_rfc3339, sh_nav_waited};
use crate::workspace::inbox::{sh_ws_inbox_is_open, sh_ws_inbox_kind_meta};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionLaneCounts {
    pub unblock: i64,
    pub review: i64,
    pub mail: i64,
    pub later: i64,
    pub oldest_needs_you_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionHeadline {
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionFleetChatInput {
    pub id: String,
    pub title: String,
    pub state: String,
    pub archived: bool,
    pub persona_name: String,
    pub repo_url: Option<String>,
    pub space_name: Option<String>,
    pub space_color: Option<String>,
    pub started_at: String,
    pub context_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionFleetWorkflowInput {
    pub id: String,
    pub name: String,
    pub state: String,
    pub last_step_node_id: Option<String>,
    pub last_step_attempt: Option<i64>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionFleetItem {
    pub id: String,
    pub kind: String,
    pub source_id: String,
    pub title: String,
    pub subtitle: String,
    pub persona_name: Option<String>,
    pub space_name: Option<String>,
    pub space_color: Option<String>,
    pub status_label: String,
    pub needs_attention: bool,
    pub started_at: String,
    pub context_tokens: Option<i64>,
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionInboxInput {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub agent_name: Option<String>,
    pub created_at: String,
    pub href: String,
    pub needs_you: bool,
    pub read: bool,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionPushInput {
    pub id: String,
    pub chat_id: String,
    pub chat_title: String,
    pub repository: String,
    pub branch: String,
    pub title: String,
    pub state: String,
    pub created_at: String,
    pub file_count: i64,
    pub persona_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionKnowledgeInput {
    pub id: String,
    pub page_id: String,
    pub page_title: String,
    pub page_path: String,
    pub state: String,
    pub note: String,
    pub created_at: String,
    pub pending_change_count: i64,
    pub total_change_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionMailInput {
    pub id: String,
    pub action: String,
    pub dry_run: bool,
    pub undone: bool,
    pub source_folder: String,
    pub target_folder: String,
    pub from_name: String,
    pub from_email: String,
    pub subject: String,
    pub reason: String,
    pub tier: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionFollowupInput {
    pub id: String,
    pub kind_label: String,
    pub subject: String,
    pub display_counterparty: String,
    pub note: String,
    pub folder: String,
    pub created_at: String,
    pub due_at: String,
    pub is_waiting_for: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionQueueRow {
    pub id: String,
    pub payload_kind: String,
    pub payload_id: String,
    pub filter: String,
    pub lane: String,
    pub kind_label: String,
    pub tone: String,
    pub title: String,
    pub subtitle: String,
    pub scope: String,
    pub created_at: String,
    pub priority: i64,
    pub can_approve: bool,
    pub can_deny: bool,
    pub can_undo: bool,
    pub open_href: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionQueueCounts {
    pub all: i64,
    pub inbox: i64,
    pub pushes: i64,
    pub knowledge: i64,
    pub mail: i64,
    pub lanes: ShWsMissionLaneCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionQueueResult {
    pub items: Vec<ShWsMissionQueueRow>,
    pub counts: ShWsMissionQueueCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionMailRuleDraft {
    pub action: String,
    pub match_field: String,
    pub match_value: String,
    pub name: String,
    pub priority: i64,
    pub target_folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsMissionNavCommand {
    SelectLane { lane: Option<String> },
    OpenMailRules,
}

fn repo_name(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if last.is_empty() {
        url.to_string()
    } else {
        last.to_string()
    }
}

fn lane_rank(lane: &str) -> i32 {
    match lane {
        "unblock" => 0,
        "review" => 1,
        "mail" => 2,
        "later" => 3,
        _ => 4,
    }
}

#[uniffi::export]
pub fn sh_ws_mission_lane_for_item(
    payload_kind: String,
    inbox_needs_you: bool,
    push_state: Option<String>,
) -> String {
    match payload_kind.as_str() {
        "inbox" => {
            if inbox_needs_you {
                "unblock"
            } else {
                "later"
            }
        }
        "pushRequest" => {
            if push_state.as_deref() == Some("pending") {
                "unblock"
            } else {
                "review"
            }
        }
        "knowledgeReview" => "review",
        "mailTriage" | "followup" => "mail",
        _ => "later",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_mission_headline(
    counts: ShWsMissionLaneCounts,
    now_epoch: f64,
) -> ShWsMissionHeadline {
    let need_you = counts.unblock + counts.review + counts.mail;
    if need_you <= 0 {
        let detail = if counts.later > 0 {
            format!("{} saved for later", counts.later)
        } else {
            "Nothing is waiting on you.".to_string()
        };
        return ShWsMissionHeadline {
            title: "All clear".to_string(),
            detail,
        };
    }
    let mut parts: Vec<String> = Vec::new();
    if counts.unblock > 0 {
        parts.push(format!(
            "{} blocking {}",
            counts.unblock,
            if counts.unblock == 1 {
                "an agent"
            } else {
                "agents"
            }
        ));
    }
    if let Some(oldest) = counts.oldest_needs_you_at {
        let waited = sh_nav_parse_rfc3339(oldest)
            .map(|ts| sh_nav_waited(ts, now_epoch))
            .unwrap_or_default();
        parts.push(format!("oldest {waited}"));
    }
    ShWsMissionHeadline {
        title: format!(
            "{need_you} {} you",
            if need_you == 1 { "needs" } else { "need" }
        ),
        detail: parts.join(" \u{00B7} "),
    }
}

#[uniffi::export]
pub fn sh_ws_mission_blocking_label(lane: String, actor_name: Option<String>) -> Option<String> {
    if lane != "unblock" {
        return None;
    }
    match actor_name {
        Some(name) if !name.is_empty() => Some(format!("Blocking {name}")),
        _ => Some("Blocking an agent".to_string()),
    }
}

#[uniffi::export]
pub fn sh_ws_mission_primary_key(
    can_approve: bool,
    can_undo: bool,
    payload_kind: String,
    has_open_href: bool,
) -> Option<String> {
    if can_approve {
        return Some("A".to_string());
    }
    if can_undo {
        return Some("U".to_string());
    }
    if payload_kind == "inbox" || payload_kind == "followup" {
        return Some("E".to_string());
    }
    if has_open_href {
        Some("\u{21B5}".to_string())
    } else {
        None
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn sh_ws_mission_why_here(
    payload_kind: String,
    summary: String,
    actor_name: Option<String>,
    needs_you: bool,
    push_state: Option<String>,
    change_count: i64,
    mail_reason: String,
    mail_source_folder: String,
    mail_target_folder: String,
    mail_action: String,
    mail_dry_run: bool,
    mail_undone: bool,
    followup_is_waiting_for: bool,
    followup_created_at: String,
    followup_due_at: String,
    now_epoch: f64,
) -> String {
    match payload_kind.as_str() {
        "inbox" => {
            let trimmed = summary.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
            let who = actor_name.unwrap_or_else(|| "An agent".to_string());
            if needs_you {
                format!("{who} is waiting on you to decide.")
            } else {
                format!("{who} shared this for your information.")
            }
        }
        "pushRequest" => {
            let who = actor_name.unwrap_or_else(|| "The agent".to_string());
            match push_state.as_deref() {
                Some("pending") => format!(
                    "{who} finished the work and is waiting on you to approve the push. The pull request opens right after."
                ),
                Some("staging") => format!(
                    "{who} is staging this branch. It moves to Unblock agents once the turn finishes."
                ),
                _ => {
                    "Pushing to GitHub now. The pull request opens when the push lands.".to_string()
                }
            }
        }
        "knowledgeReview" => {
            if change_count <= 0 {
                "A suggested edit to this page is waiting on your review.".to_string()
            } else {
                format!(
                    "An agent suggested {change_count} {} to this page.",
                    if change_count == 1 { "edit" } else { "edits" }
                )
            }
        }
        "mailTriage" => {
            let reason = mail_reason.trim();
            let because = if reason.is_empty() {
                String::new()
            } else {
                format!(" ({reason})")
            };
            if mail_undone {
                return format!("You moved this back to {mail_source_folder}.");
            }
            if mail_action == "keep" {
                return format!("Mail Butler kept this in {mail_source_folder}{because}.");
            }
            if mail_dry_run {
                return format!(
                    "Mail Butler would file this to {mail_target_folder}{because}. Dry-run only: nothing moved."
                );
            }
            format!(
                "Mail Butler filed this to {mail_target_folder}{because}. Undo if it belongs in your Inbox."
            )
        }
        "followup" => {
            if !followup_is_waiting_for {
                return "You snoozed this thread and it's due again.".to_string();
            }
            let since = sh_nav_parse_rfc3339(followup_created_at)
                .or_else(|| sh_nav_parse_rfc3339(followup_due_at))
                .unwrap_or(now_epoch);
            let days = (((now_epoch - since) / 86_400.0) as i64).max(0);
            if days == 0 {
                "Waiting on their reply since today.".to_string()
            } else {
                format!(
                    "Waiting {days} {} on their reply.",
                    if days == 1 { "day" } else { "days" }
                )
            }
        }
        _ => String::new(),
    }
}

#[uniffi::export]
pub fn sh_ws_mission_nav_command(
    navigator_id: String,
    item_id: String,
) -> Option<ShWsMissionNavCommand> {
    if navigator_id != "mission" {
        return None;
    }
    if item_id == "mission:mail-rules" {
        return Some(ShWsMissionNavCommand::OpenMailRules);
    }
    if item_id == "lane:all" {
        return Some(ShWsMissionNavCommand::SelectLane { lane: None });
    }
    let lane = item_id.strip_prefix("lane:")?;
    if matches!(lane, "unblock" | "review" | "mail" | "later") {
        Some(ShWsMissionNavCommand::SelectLane {
            lane: Some(lane.to_string()),
        })
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_mission_build_fleet(
    chats: Vec<ShWsMissionFleetChatInput>,
    workflow_runs: Vec<ShWsMissionFleetWorkflowInput>,
) -> Vec<ShWsMissionFleetItem> {
    let mut out: Vec<ShWsMissionFleetItem> = Vec::new();

    for chat in chats {
        if chat.state != "running" || chat.archived {
            continue;
        }
        let mut sub_parts: Vec<String> = Vec::new();
        if !chat.persona_name.is_empty() {
            sub_parts.push(chat.persona_name.clone());
        }
        if let Some(ref url) = chat.repo_url {
            let rn = repo_name(url);
            if !rn.is_empty() {
                sub_parts.push(rn);
            }
        }
        out.push(ShWsMissionFleetItem {
            id: format!("chat:{}", chat.id),
            kind: "chat".into(),
            source_id: chat.id.clone(),
            title: if chat.title.is_empty() {
                "Untitled chat".into()
            } else {
                chat.title
            },
            subtitle: sub_parts.join(" \u{00B7} "),
            persona_name: Some(chat.persona_name),
            space_name: chat.space_name,
            space_color: chat.space_color,
            status_label: "Running".into(),
            needs_attention: false,
            started_at: chat.started_at,
            context_tokens: chat.context_tokens,
            href: format!("/chat/{}", chat.id),
        });
    }

    for run in workflow_runs {
        if run.state != "running" && run.state != "waiting" {
            continue;
        }
        let step_summary = if run.state == "waiting" {
            "Waiting for gate approval".to_string()
        } else if let (Some(node_id), Some(attempt)) =
            (run.last_step_node_id, run.last_step_attempt)
        {
            format!("Step {node_id} \u{00B7} attempt {attempt}")
        } else {
            "Running workflow".to_string()
        };
        let is_waiting = run.state == "waiting";
        out.push(ShWsMissionFleetItem {
            id: format!("workflow:{}", run.id),
            kind: "workflow".into(),
            source_id: run.id.clone(),
            title: if run.name.is_empty() {
                "Workflow run".into()
            } else {
                run.name
            },
            subtitle: step_summary,
            persona_name: None,
            space_name: Some("Workflow".into()),
            space_color: None,
            status_label: if is_waiting { "Waiting" } else { "Running" }.into(),
            needs_attention: is_waiting,
            started_at: run.created_at,
            context_tokens: None,
            href: format!("/workflows/runs/{}", run.id),
        });
    }

    out.sort_by(|lhs, rhs| {
        if lhs.needs_attention != rhs.needs_attention {
            return rhs.needs_attention.cmp(&lhs.needs_attention);
        }
        let l_date = sh_nav_parse_rfc3339(lhs.started_at.clone()).unwrap_or(f64::NEG_INFINITY);
        let r_date = sh_nav_parse_rfc3339(rhs.started_at.clone()).unwrap_or(f64::NEG_INFINITY);
        if l_date != r_date {
            return r_date.total_cmp(&l_date);
        }
        lhs.id.cmp(&rhs.id)
    });
    out
}

#[uniffi::export]
pub fn sh_ws_mission_format_context_tokens(tokens: Option<i64>) -> Option<String> {
    let t = tokens?;
    if t <= 0 {
        return None;
    }
    if t >= 1_000_000 {
        Some(format!("{:.1}M tok", (t as f64) / 1_000_000.0))
    } else if t >= 1_000 {
        Some(format!("{}k tok", t / 1_000))
    } else {
        Some(format!("{t} tok"))
    }
}

fn mail_matches_subfilter(entry: &ShWsMissionMailInput, subfilter: &str) -> bool {
    match subfilter {
        "moved" => entry.action == "move" && !entry.undone,
        "kept" => entry.action == "keep",
        "dryRun" => entry.dry_run,
        "undone" => entry.undone,
        _ => true,
    }
}

fn build_mail_row(entry: &ShWsMissionMailInput) -> ShWsMissionQueueRow {
    let is_moved = entry.action == "move";
    let kind_label = if entry.undone {
        "Undone".to_string()
    } else if entry.dry_run {
        if is_moved {
            "Dry-Run Move".to_string()
        } else {
            "Dry-Run Keep".to_string()
        }
    } else if is_moved {
        format!("Filed \u{2192} {}", entry.target_folder)
    } else {
        "Kept".to_string()
    };
    let tone = if entry.undone || entry.dry_run {
        "review"
    } else if is_moved {
        "human"
    } else {
        "done"
    };
    let sender = if entry.from_name.is_empty() {
        entry.from_email.clone()
    } else {
        format!("{} <{}>", entry.from_name, entry.from_email)
    };
    let sub_parts: Vec<&str> = [sender.as_str(), entry.reason.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    ShWsMissionQueueRow {
        id: format!("mail:{}", entry.id),
        payload_kind: "mailTriage".into(),
        payload_id: entry.id.clone(),
        filter: "mail".into(),
        lane: "mail".into(),
        kind_label,
        tone: tone.into(),
        title: if entry.subject.is_empty() {
            "(No subject)".into()
        } else {
            entry.subject.clone()
        },
        subtitle: sub_parts.join(" \u{00B7} "),
        scope: entry.tier.to_uppercase(),
        created_at: entry.created_at.clone(),
        priority: 3,
        can_approve: false,
        can_deny: false,
        can_undo: is_moved && !entry.dry_run && !entry.undone,
        open_href: None,
    }
}

fn compute_lane_counts(rows: &[ShWsMissionQueueRow]) -> ShWsMissionLaneCounts {
    let mut unblock = 0_i64;
    let mut review = 0_i64;
    let mut mail = 0_i64;
    let mut later = 0_i64;
    let mut oldest: Option<(f64, String)> = None;
    for r in rows {
        match r.lane.as_str() {
            "unblock" => unblock += 1,
            "review" => review += 1,
            "mail" => mail += 1,
            _ => later += 1,
        }
        if r.lane == "later" {
            continue;
        }
        if let Some(ts) = sh_nav_parse_rfc3339(r.created_at.clone()) {
            let replace = match &oldest {
                None => true,
                Some((cur, _)) => ts < *cur,
            };
            if replace {
                oldest = Some((ts, r.created_at.clone()));
            }
        }
    }
    ShWsMissionLaneCounts {
        unblock,
        review,
        mail,
        later,
        oldest_needs_you_at: oldest.map(|(_, iso)| iso),
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn sh_ws_mission_build_queue(
    inbox_items: Vec<ShWsMissionInboxInput>,
    push_requests: Vec<ShWsMissionPushInput>,
    knowledge_reviews: Vec<ShWsMissionKnowledgeInput>,
    mail_entries: Vec<ShWsMissionMailInput>,
    followups: Vec<ShWsMissionFollowupInput>,
    filter: String,
    lane: Option<String>,
    mail_subfilter: String,
    search: String,
) -> ShWsMissionQueueResult {
    let inbox_rows: Vec<ShWsMissionQueueRow> = inbox_items
        .into_iter()
        .filter(|it| sh_ws_inbox_is_open(it.resolved, it.read))
        .map(|it| {
            let meta = sh_ws_inbox_kind_meta(it.kind.clone());
            let tone = match meta.tone.as_str() {
                "human" => "human",
                "blocked" => "blocked",
                _ => "review",
            };
            let can_decide = it.kind == "approval";
            let priority = if it.needs_you { 0 } else { 2 };
            let sub_parts: Vec<&str> = [it.agent_name.as_deref(), Some(it.summary.as_str())]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect();
            ShWsMissionQueueRow {
                id: format!("inbox:{}", it.id),
                payload_kind: "inbox".into(),
                payload_id: it.id,
                filter: "inbox".into(),
                lane: if it.needs_you { "unblock" } else { "later" }.into(),
                kind_label: meta.label,
                tone: tone.into(),
                title: it.title,
                subtitle: sub_parts.join(" \u{00B7} "),
                scope: String::new(),
                created_at: it.created_at,
                priority,
                can_approve: can_decide,
                can_deny: can_decide,
                can_undo: false,
                open_href: if it.href.is_empty() {
                    None
                } else {
                    Some(it.href)
                },
            }
        })
        .collect();

    let push_rows: Vec<ShWsMissionQueueRow> = push_requests
        .into_iter()
        .map(|req| {
            let rn = repo_name(&req.repository);
            let is_pending = req.state == "pending";
            let state_label = match req.state.as_str() {
                "staging" => "Staging PR",
                "pushing" => "Pushing PR",
                _ => "PR Push",
            };
            let file_summary = if req.file_count == 0 {
                req.branch.clone()
            } else {
                format!(
                    "{} \u{00B7} {} file{}",
                    req.branch,
                    req.file_count,
                    if req.file_count == 1 { "" } else { "s" }
                )
            };
            let sub_parts: Vec<&str> = [
                req.persona_name.as_deref(),
                Some(file_summary.as_str()),
                Some(req.chat_title.as_str()),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
            ShWsMissionQueueRow {
                id: format!("push:{}", req.id),
                payload_kind: "pushRequest".into(),
                payload_id: req.id,
                filter: "pushes".into(),
                lane: if is_pending { "unblock" } else { "review" }.into(),
                kind_label: state_label.into(),
                tone: if is_pending { "human" } else { "review" }.into(),
                title: if req.title.is_empty() {
                    req.branch
                } else {
                    req.title
                },
                subtitle: sub_parts.join(" \u{00B7} "),
                scope: rn,
                created_at: req.created_at,
                priority: if is_pending { 0 } else { 1 },
                can_approve: is_pending,
                can_deny: is_pending,
                can_undo: false,
                open_href: Some(format!("/chat/{}", req.chat_id)),
            }
        })
        .collect();

    let knowledge_rows: Vec<ShWsMissionQueueRow> = knowledge_reviews
        .into_iter()
        .map(|rev| {
            let pending_count = rev.pending_change_count.max(rev.total_change_count);
            let change_summary = if pending_count > 0 {
                format!(
                    "{pending_count} change{} pending",
                    if pending_count == 1 { "" } else { "s" }
                )
            } else {
                "Review pending".to_string()
            };
            let mut sub_parts: Vec<&str> = Vec::new();
            if !rev.note.is_empty() {
                sub_parts.push(&rev.note);
            }
            sub_parts.push(&change_summary);
            let has_pending = rev.pending_change_count > 0;
            ShWsMissionQueueRow {
                id: format!("knowledge:{}", rev.id),
                payload_kind: "knowledgeReview".into(),
                payload_id: rev.id,
                filter: "knowledge".into(),
                lane: "review".into(),
                kind_label: if rev.state == "suggested" {
                    "Suggestion"
                } else {
                    "Page Review"
                }
                .into(),
                tone: "human".into(),
                title: if rev.page_title.is_empty() {
                    rev.page_path.clone()
                } else {
                    rev.page_title
                },
                subtitle: sub_parts.join(" \u{00B7} "),
                scope: rev.page_path,
                created_at: rev.created_at,
                priority: 1,
                can_approve: has_pending,
                can_deny: has_pending,
                can_undo: false,
                open_href: Some(format!("/knowledge/{}", rev.page_id)),
            }
        })
        .collect();

    let mail_rows: Vec<ShWsMissionQueueRow> = mail_entries
        .iter()
        .filter(|e| mail_matches_subfilter(e, &mail_subfilter))
        .map(build_mail_row)
        .collect();

    let followup_rows: Vec<ShWsMissionQueueRow> = followups
        .into_iter()
        .map(|f| {
            let sub_parts: Vec<&str> = [f.display_counterparty.as_str(), f.note.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            ShWsMissionQueueRow {
                id: format!("followup:{}", f.id),
                payload_kind: "followup".into(),
                payload_id: f.id,
                filter: "mail".into(),
                lane: "mail".into(),
                kind_label: f.kind_label,
                tone: "human".into(),
                title: if f.subject.is_empty() {
                    "(No subject)".into()
                } else {
                    f.subject
                },
                subtitle: sub_parts.join(" \u{00B7} "),
                scope: f.folder,
                created_at: if f.created_at.is_empty() {
                    f.due_at
                } else {
                    f.created_at
                },
                priority: 3,
                can_approve: false,
                can_deny: false,
                can_undo: false,
                open_href: Some("/settings?section=mail".into()),
            }
        })
        .collect();

    let mail_for_all: Vec<ShWsMissionQueueRow> = mail_entries
        .iter()
        .filter(|e| e.action == "move" && !e.undone)
        .map(build_mail_row)
        .collect();

    let mut all_rows: Vec<ShWsMissionQueueRow> = Vec::new();
    all_rows.extend(inbox_rows.iter().cloned());
    all_rows.extend(push_rows.iter().cloned());
    all_rows.extend(knowledge_rows.iter().cloned());
    all_rows.extend(mail_for_all.iter().cloned());
    all_rows.extend(followup_rows.iter().cloned());

    let counts = ShWsMissionQueueCounts {
        all: all_rows.len() as i64,
        inbox: inbox_rows.len() as i64,
        pushes: push_rows.len() as i64,
        knowledge: knowledge_rows.len() as i64,
        mail: (mail_entries.len() + followup_rows.len()) as i64,
        lanes: compute_lane_counts(&all_rows),
    };

    let mut selected: Vec<ShWsMissionQueueRow> = match filter.as_str() {
        "inbox" => inbox_rows,
        "pushes" => push_rows,
        "knowledge" => knowledge_rows,
        "mail" => {
            if mail_subfilter == "all" {
                let mut v = mail_for_all;
                v.extend(followup_rows);
                v
            } else {
                mail_rows
            }
        }
        _ => all_rows,
    };

    if let Some(ref target_lane) = lane {
        selected.retain(|it| &it.lane == target_lane);
    }

    let needle = search.trim().to_lowercase();
    if !needle.is_empty() {
        selected.retain(|it| {
            it.title.to_lowercase().contains(&needle)
                || it.subtitle.to_lowercase().contains(&needle)
                || it.scope.to_lowercase().contains(&needle)
                || it.kind_label.to_lowercase().contains(&needle)
        });
    }

    let is_all_filter = filter == "all";
    selected.sort_by(|lhs, rhs| {
        let ll = lane_rank(&lhs.lane);
        let rl = lane_rank(&rhs.lane);
        if ll != rl {
            return ll.cmp(&rl);
        }
        if is_all_filter && lhs.priority != rhs.priority {
            return lhs.priority.cmp(&rhs.priority);
        }
        let l_date = sh_nav_parse_rfc3339(lhs.created_at.clone()).unwrap_or(f64::NEG_INFINITY);
        let r_date = sh_nav_parse_rfc3339(rhs.created_at.clone()).unwrap_or(f64::NEG_INFINITY);
        if l_date != r_date {
            return r_date.total_cmp(&l_date);
        }
        lhs.id.cmp(&rhs.id)
    });

    ShWsMissionQueueResult {
        items: selected,
        counts,
    }
}

#[uniffi::export]
pub fn sh_ws_mission_clear_confirmation_title(scope: String, total_count: i64) -> String {
    let noun = if total_count == 1 { "item" } else { "items" };
    match scope.as_str() {
        "inbox" => format!("Clear {total_count} Inbox {noun}?"),
        "pushes" => format!(
            "Decline {total_count} pending PR {}?",
            if total_count == 1 { "push" } else { "pushes" }
        ),
        "knowledge" => format!(
            "Dismiss {total_count} Knowledge {}?",
            if total_count == 1 {
                "review"
            } else {
                "reviews"
            }
        ),
        "mail" => format!(
            "Clear {total_count} Mail Butler {}?",
            if total_count == 1 { "entry" } else { "entries" }
        ),
        _ => format!("Clear {total_count} Mission Control {noun}?"),
    }
}

#[uniffi::export]
pub fn sh_ws_mission_clear_confirmation_message(
    inbox_count: i64,
    push_count: i64,
    knowledge_count: i64,
    mail_count: i64,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if inbox_count > 0 {
        parts.push(format!(
            "mark {inbox_count} Inbox {} done",
            if inbox_count == 1 { "item" } else { "items" }
        ));
    }
    if push_count > 0 {
        parts.push(format!(
            "decline {push_count} pending PR {}",
            if push_count == 1 { "push" } else { "pushes" }
        ));
    }
    if knowledge_count > 0 {
        parts.push(format!(
            "dismiss {knowledge_count} Knowledge {} (pages stay as-is)",
            if knowledge_count == 1 {
                "review"
            } else {
                "reviews"
            }
        ));
    }
    if mail_count > 0 {
        parts.push(format!(
            "dismiss {mail_count} Mail Butler {}",
            if mail_count == 1 { "entry" } else { "entries" }
        ));
    }
    match parts.len() {
        0 => "Nothing to clear.".to_string(),
        1 => format!("This will {}.", parts[0]),
        2 => format!("This will {} and {}.", parts[0], parts[1]),
        _ => {
            let last = parts.pop().unwrap_or_default();
            format!("This will {}, and {last}.", parts.join(", "))
        }
    }
}

#[uniffi::export]
pub fn sh_ws_mission_sender_domain(email: String) -> Option<String> {
    let trimmed = email.trim().to_ascii_lowercase();
    let (_, after) = trimmed.rsplit_once('@')?;
    let domain = after.trim_matches(|c| c == '>' || c == ' ');
    if !domain.is_empty() && domain.contains('.') {
        Some(domain.to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_mission_keep_sender_rule(
    from_email: String,
    from_name: String,
) -> Option<ShWsMissionMailRuleDraft> {
    let email = from_email.trim().to_ascii_lowercase();
    if email.is_empty() {
        return None;
    }
    let label = if from_name.is_empty() {
        email.clone()
    } else {
        from_name
    };
    Some(ShWsMissionMailRuleDraft {
        action: "keep".into(),
        match_field: "from_email".into(),
        match_value: email,
        name: format!("Keep {label}"),
        priority: 10,
        target_folder: String::new(),
    })
}

#[uniffi::export]
pub fn sh_ws_mission_move_domain_rule(
    from_email: String,
    target_folder: String,
) -> Option<ShWsMissionMailRuleDraft> {
    let domain = sh_ws_mission_sender_domain(from_email)?;
    let folder = target_folder.trim().to_string();
    if folder.is_empty() {
        return None;
    }
    Some(ShWsMissionMailRuleDraft {
        action: "move".into(),
        match_field: "from_domain".into(),
        match_value: domain.clone(),
        name: format!("File @{domain} \u{2192} {folder}"),
        priority: 20,
        target_folder: folder,
    })
}

#[uniffi::export]
pub fn sh_ws_mission_api_path(endpoint: String) -> String {
    match endpoint.as_str() {
        "push_requests" => "/api/v1/mission/push-requests",
        "clear" => "/api/v1/mission/clear",
        _ => "/api/v1/mission",
    }
    .to_string()
}

// MARK: - Lane / filter metadata, grouping, clear plan, mail subfilter

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionLaneMeta {
    pub label: String,
    pub section_title: String,
    pub tone: String,
    pub shortcut_key: String,
}

#[uniffi::export]
pub fn sh_ws_mission_lane_meta(lane: String) -> ShWsMissionLaneMeta {
    let (label, section_title, tone, key) = match lane.as_str() {
        "unblock" => ("Unblock agents", "BLOCKING AN AGENT", "human", "2"),
        "review" => ("Reviews", "REVIEWS", "accent", "3"),
        "mail" => ("Mail triage", "MAIL TRIAGE", "done", "4"),
        _ => ("Later", "LATER", "neutral", "5"),
    };
    ShWsMissionLaneMeta {
        label: label.into(),
        section_title: section_title.into(),
        tone: tone.into(),
        shortcut_key: key.into(),
    }
}

#[uniffi::export]
pub fn sh_ws_mission_filter_label(filter: String) -> String {
    match filter.as_str() {
        "inbox" => "Inbox",
        "pushes" => "PR Pushes",
        "knowledge" => "Knowledge",
        "mail" => "Mail Butler",
        _ => "All",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_mission_subfilter_label(subfilter: String) -> String {
    match subfilter.as_str() {
        "moved" => "Moved",
        "kept" => "Kept",
        "dryRun" => "Dry-Run",
        "undone" => "Undone",
        _ => "To check",
    }
    .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionLaneItem {
    pub lane: String,
    pub created_at: String,
}

/// Lane counts plus the oldest non-`later` item's timestamp (RFC 3339 ordering).
#[uniffi::export]
pub fn sh_ws_mission_lane_counts(items: Vec<ShWsMissionLaneItem>) -> ShWsMissionLaneCounts {
    let mut counts = ShWsMissionLaneCounts {
        unblock: 0,
        review: 0,
        mail: 0,
        later: 0,
        oldest_needs_you_at: None,
    };
    let mut oldest: Option<(f64, String)> = None;
    for item in items {
        match item.lane.as_str() {
            "unblock" => counts.unblock += 1,
            "review" => counts.review += 1,
            "mail" => counts.mail += 1,
            _ => counts.later += 1,
        }
        if item.lane == "later" {
            continue;
        }
        let Some(ts) = sh_nav_parse_rfc3339(item.created_at.clone()) else {
            continue;
        };
        if matches!(&oldest, Some((cur, _)) if *cur <= ts) {
            continue;
        }
        oldest = Some((ts, item.created_at));
    }
    counts.oldest_needs_you_at = oldest.map(|(_, iso)| iso);
    counts
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionLaneRun {
    pub lane: String,
    pub start: u32,
    pub count: u32,
}

/// Collapses consecutive equal lanes into runs (`start` index + `count`).
#[uniffi::export]
pub fn sh_ws_mission_group_lanes(lanes: Vec<String>) -> Vec<ShWsMissionLaneRun> {
    let mut runs: Vec<ShWsMissionLaneRun> = Vec::new();
    for (i, lane) in lanes.into_iter().enumerate() {
        match runs.last_mut() {
            Some(last) if last.lane == lane => last.count += 1,
            _ => runs.push(ShWsMissionLaneRun {
                lane,
                start: i as u32,
                count: 1,
            }),
        }
    }
    runs
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionClearInput {
    pub payload_kind: String,
    pub id: String,
    pub push_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionClearIds {
    pub inbox_ids: Vec<String>,
    pub push_request_ids: Vec<String>,
    pub knowledge_review_ids: Vec<String>,
    pub mail_triage_ids: Vec<String>,
}

#[uniffi::export]
pub fn sh_ws_mission_clear_plan(items: Vec<ShWsMissionClearInput>) -> ShWsMissionClearIds {
    let mut out = ShWsMissionClearIds {
        inbox_ids: vec![],
        push_request_ids: vec![],
        knowledge_review_ids: vec![],
        mail_triage_ids: vec![],
    };
    for item in items {
        match item.payload_kind.as_str() {
            "inbox" => out.inbox_ids.push(item.id),
            "pushRequest" if item.push_pending => out.push_request_ids.push(item.id),
            "knowledgeReview" => out.knowledge_review_ids.push(item.id),
            "mailTriage" => out.mail_triage_ids.push(item.id),
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsMissionMailFilterInput {
    pub action: String,
    pub dry_run: bool,
    pub undone: bool,
}

/// Indices of entries passing the Mail Butler subfilter, in input order.
#[uniffi::export]
pub fn sh_ws_mission_filter_mail(
    entries: Vec<ShWsMissionMailFilterInput>,
    subfilter: String,
) -> Vec<u32> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| match subfilter.as_str() {
            "moved" => e.action == "move" && !e.undone,
            "kept" => e.action == "keep",
            "dryRun" => e.dry_run,
            "undone" => e.undone,
            _ => true,
        })
        .map(|(i, _)| i as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fleet_prioritizes_waiting_workflows() {
        let fleet = sh_ws_mission_build_fleet(
            vec![
                ShWsMissionFleetChatInput {
                    id: "c1".into(),
                    title: "Running feature".into(),
                    state: "running".into(),
                    archived: false,
                    persona_name: "Judy".into(),
                    repo_url: Some("https://github.com/acme/vesper.git".into()),
                    space_name: Some("Vesper".into()),
                    space_color: Some("blue".into()),
                    started_at: "2026-11-29T02:00:00Z".into(),
                    context_tokens: Some(42_000),
                },
                ShWsMissionFleetChatInput {
                    id: "c2".into(),
                    title: "Idle".into(),
                    state: "idle".into(),
                    archived: false,
                    persona_name: "Judy".into(),
                    repo_url: None,
                    space_name: None,
                    space_color: None,
                    started_at: "2026-11-29T02:00:00Z".into(),
                    context_tokens: None,
                },
            ],
            vec![ShWsMissionFleetWorkflowInput {
                id: "w1".into(),
                name: "Battlemap Gate".into(),
                state: "waiting".into(),
                last_step_node_id: None,
                last_step_attempt: None,
                created_at: "2026-11-29T01:00:00Z".into(),
            }],
        );
        let ids: Vec<&str> = fleet.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, vec!["workflow:w1", "chat:c1"]);
        assert_eq!(
            sh_ws_mission_format_context_tokens(Some(42_000)).as_deref(),
            Some("42k tok")
        );
    }

    #[test]
    fn mail_rules_and_clear_confirmation() {
        assert_eq!(
            sh_ws_mission_sender_domain("News@Sub.Example.COM".into()).as_deref(),
            Some("sub.example.com")
        );
        let rule =
            sh_ws_mission_move_domain_rule("News@Sub.Example.COM".into(), "Newsletters".into())
                .unwrap();
        assert_eq!(rule.match_value, "sub.example.com");
        assert_eq!(rule.name, "File @sub.example.com \u{2192} Newsletters");

        assert_eq!(
            sh_ws_mission_clear_confirmation_message(2, 1, 1, 0),
            "This will mark 2 Inbox items done, decline 1 pending PR push, and dismiss 1 Knowledge review (pages stay as-is)."
        );
    }

    #[test]
    fn lanes_meta_group_clear_and_mail_filter() {
        assert_eq!(sh_ws_mission_lane_meta("unblock".into()).shortcut_key, "2");
        assert_eq!(sh_ws_mission_lane_meta("later".into()).label, "Later");
        assert_eq!(sh_ws_mission_filter_label("pushes".into()), "PR Pushes");
        assert_eq!(sh_ws_mission_subfilter_label("all".into()), "To check");
        let counts = sh_ws_mission_lane_counts(vec![
            ShWsMissionLaneItem {
                lane: "review".into(),
                created_at: "2026-11-29T02:00:00Z".into(),
            },
            ShWsMissionLaneItem {
                lane: "later".into(),
                created_at: "2026-01-01T00:00:00Z".into(),
            },
            ShWsMissionLaneItem {
                lane: "mail".into(),
                created_at: "2026-11-29T01:00:00Z".into(),
            },
        ]);
        assert_eq!((counts.review, counts.mail, counts.later), (1, 1, 1));
        assert_eq!(
            counts.oldest_needs_you_at.as_deref(),
            Some("2026-11-29T01:00:00Z")
        );
        let runs = sh_ws_mission_group_lanes(vec!["a".into(), "a".into(), "b".into(), "a".into()]);
        assert_eq!(
            runs.iter().map(|r| (r.start, r.count)).collect::<Vec<_>>(),
            vec![(0, 2), (2, 1), (3, 1)]
        );
        let plan = sh_ws_mission_clear_plan(vec![
            ShWsMissionClearInput {
                payload_kind: "pushRequest".into(),
                id: "p1".into(),
                push_pending: true,
            },
            ShWsMissionClearInput {
                payload_kind: "pushRequest".into(),
                id: "p2".into(),
                push_pending: false,
            },
            ShWsMissionClearInput {
                payload_kind: "followup".into(),
                id: "f".into(),
                push_pending: false,
            },
            ShWsMissionClearInput {
                payload_kind: "inbox".into(),
                id: "i".into(),
                push_pending: false,
            },
        ]);
        assert_eq!(plan.push_request_ids, vec!["p1"]);
        assert_eq!(plan.inbox_ids, vec!["i"]);
        let mail = |a: &str, d, u| ShWsMissionMailFilterInput {
            action: a.into(),
            dry_run: d,
            undone: u,
        };
        let es = vec![
            mail("move", false, false),
            mail("move", false, true),
            mail("keep", true, false),
        ];
        assert_eq!(
            sh_ws_mission_filter_mail(es.clone(), "moved".into()),
            vec![0]
        );
        assert_eq!(
            sh_ws_mission_filter_mail(es.clone(), "dryRun".into()),
            vec![2]
        );
        assert_eq!(sh_ws_mission_filter_mail(es, "all".into()), vec![0, 1, 2]);
    }
}
