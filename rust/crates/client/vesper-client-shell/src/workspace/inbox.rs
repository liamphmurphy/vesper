//! Inbox grouping, ordering, focus navigation, ID parsing, and persona resolution
//! (`InboxLogic.swift`).

use crate::nav::api_date::sh_nav_parse_rfc3339;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsInboxKindMeta {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsInboxItemInput {
    pub id: String,
    pub kind_name: String,
    pub created_at: String,
    pub resolved: bool,
    pub read: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsInboxGroupOutput {
    pub key: String,
    pub label: String,
    pub item_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsWorkPersonaInput {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsWorkPersonaFace {
    Photo { url: String },
    Character { svg: String },
    Initial,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsInboxNavAction {
    SelectView { view: String },
    SelectSort { sort: String },
    SelectItem { item_id: String },
}

const GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "approval",
        "Approvals",
        &[
            "approval",
            "connector_approval",
            "secret_approval",
            "vm_dep_approval",
        ],
    ),
    ("secrets", "Secrets", &["secret_expiring"]),
    ("scheduled", "Scheduled tasks", &["scheduled"]),
    ("question", "Questions", &["question"]),
    ("runs", "Failed & stalled runs", &["blocked", "stalled"]),
    (
        "pr_feedback",
        "PR feedback",
        &["pr_ci_failed", "pr_review_comments"],
    ),
    ("mockup", "Mockups", &["mockup"]),
    ("planning", "Proposals", &["planning"]),
    ("budget_paused", "Budget paused", &["budget_paused"]),
    ("goal_paused", "Paused goals", &["goal_paused"]),
    (
        "space_memory_proposal",
        "Space memory",
        &["space_memory_proposal"],
    ),
    ("skill_proposal", "Learned skills", &["skill_proposal"]),
    ("review", "Reviews", &["review"]),
    ("dispatch", "Dispatch", &["dispatch"]),
    ("mention", "Mentions", &["mention"]),
    ("suggestion", "Wiki edits", &["suggestion"]),
    ("merged", "Merged PRs", &["merged"]),
    ("pr_approved", "Approved PRs", &["pr_approved"]),
];

const AGENT_HUES: &[&str] = &[
    "atlas", "quill", "sentry", "juno", "nova", "relay", "pike", "echo",
];

#[uniffi::export]
pub fn sh_ws_inbox_kind_meta(name: String) -> ShWsInboxKindMeta {
    let (label, tone) = match name.as_str() {
        "approval" => ("Approval", "human"),
        "question" => ("Question", "human"),
        "blocked" => ("Failed", "blocked"),
        "stalled" => ("Stalled", "blocked"),
        "pr_ci_failed" => ("CI failed", "blocked"),
        "pr_review_comments" => ("Review comments", "human"),
        "mockup" => ("Mockup", "human"),
        "planning" => ("Proposal", "human"),
        "review" => ("Review", "info"),
        "dispatch" => ("Dispatch", "info"),
        "mention" => ("Mention", "info"),
        "suggestion" => ("Wiki edit", "info"),
        "workflow_gate" => ("Workflow", "human"),
        "scheduled" => ("Scheduled", "info"),
        "connector_approval" => ("Connector", "human"),
        "secret_approval" => ("Secret", "human"),
        "vm_dep_approval" => ("VM Deps", "human"),
        "secret_expiring" => ("Expiring", "human"),
        "budget_paused" => ("Budget paused", "human"),
        "goal_paused" => ("Goal paused", "human"),
        "space_memory_proposal" => ("Space memory", "human"),
        "skill_proposal" => ("Learned skill", "human"),
        "merged" => ("Merged", "info"),
        "pr_approved" => ("Approved", "info"),
        _ => {
            return ShWsInboxKindMeta {
                label: name,
                tone: "info".to_string(),
            };
        }
    };
    ShWsInboxKindMeta {
        label: label.to_string(),
        tone: tone.to_string(),
    }
}

#[uniffi::export]
pub fn sh_ws_inbox_kind_rank(kind: String) -> i64 {
    GROUPS
        .iter()
        .position(|(_, _, kinds)| kinds.contains(&kind.as_str()))
        .unwrap_or(GROUPS.len()) as i64
}

#[uniffi::export]
pub fn sh_ws_inbox_is_open(resolved: bool, read: bool) -> bool {
    !resolved && !read
}

#[uniffi::export]
pub fn sh_ws_inbox_group(
    items: Vec<ShWsInboxItemInput>,
    view: String,
    sort: String,
) -> Vec<ShWsInboxGroupOutput> {
    let want_open = view == "open";
    let ascending = sort == "oldest";
    let shown: Vec<(&ShWsInboxItemInput, f64)> = items
        .iter()
        .filter(|it| sh_ws_inbox_is_open(it.resolved, it.read) == want_open)
        .map(|it| {
            let epoch = sh_nav_parse_rfc3339(it.created_at.clone()).unwrap_or(0.0);
            (it, epoch)
        })
        .collect();

    let mut out = Vec::new();
    for &(key, label, kinds) in GROUPS {
        let mut members: Vec<(&ShWsInboxItemInput, f64)> = shown
            .iter()
            .copied()
            .filter(|(it, _)| kinds.contains(&it.kind_name.as_str()))
            .collect();
        if members.is_empty() {
            continue;
        }
        members.sort_by(|(a, ta), (b, tb)| {
            if ta != tb {
                if ascending {
                    ta.total_cmp(tb)
                } else {
                    tb.total_cmp(ta)
                }
            } else {
                a.id.cmp(&b.id)
            }
        });
        out.push(ShWsInboxGroupOutput {
            key: key.to_string(),
            label: label.to_string(),
            item_ids: members.into_iter().map(|(it, _)| it.id.clone()).collect(),
        });
    }
    out
}

#[uniffi::export]
pub fn sh_ws_inbox_next_selection(
    ids: Vec<String>,
    selected: Option<String>,
    last_index: i64,
) -> Option<String> {
    if let Some(ref sel) = selected
        && ids.contains(sel)
    {
        return Some(sel.clone());
    }
    if ids.is_empty() {
        return None;
    }
    let idx = last_index.clamp(0, (ids.len() - 1) as i64) as usize;
    Some(ids[idx].clone())
}

#[uniffi::export]
pub fn sh_ws_inbox_step(ids: Vec<String>, selected: Option<String>, by: i64) -> Option<String> {
    if ids.is_empty() {
        return None;
    }
    let len = ids.len() as i64;
    let Some(sel) = selected else {
        return if by > 0 {
            ids.first().cloned()
        } else {
            ids.last().cloned()
        };
    };
    let Some(at) = ids.iter().position(|id| id == &sel) else {
        return if by > 0 {
            ids.first().cloned()
        } else {
            ids.last().cloned()
        };
    };
    let next = ((at as i64 + by).rem_euclid(len)) as usize;
    Some(ids[next].clone())
}

#[uniffi::export]
pub fn sh_ws_inbox_is_external_href(href: String) -> bool {
    href.starts_with("http://") || href.starts_with("https://")
}

#[uniffi::export]
pub fn sh_ws_inbox_approval_id(item_id: String) -> Option<String> {
    item_id.strip_prefix("approval:").map(|s| s.to_string())
}

#[uniffi::export]
pub fn sh_ws_inbox_prefixed_non_empty_id(item_id: String, prefix: String) -> Option<String> {
    let rest = item_id.strip_prefix(&prefix)?;
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

#[uniffi::export]
pub fn sh_ws_inbox_chat_id_from_href(href: String) -> Option<String> {
    let clean = href.split('#').next().unwrap_or(&href);
    let clean = clean.split('?').next().unwrap_or(clean);
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() == 2 && parts[0] == "chat" && !parts[1].is_empty() {
        Some(parts[1].to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_inbox_push_request_id(item_id: String) -> Option<String> {
    for prefix in ["pr_ci_failed:push:", "pr_review_comments:push:"] {
        if let Some(rest) = item_id.strip_prefix(prefix) {
            return Some(rest.to_string());
        }
    }
    None
}

#[uniffi::export]
pub fn sh_ws_inbox_goal_paused_id(item_id: String) -> Option<String> {
    let rest = item_id.strip_prefix("goal_paused:")?;
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

#[uniffi::export]
pub fn sh_ws_inbox_headline(kind: String, agent: String) -> Option<String> {
    let s = match kind.as_str() {
        "approval" => format!("{agent} is waiting for your approval"),
        "question" => format!("{agent} is asking you"),
        "blocked" => format!("{agent}\u{2019}s run failed"),
        "stalled" => format!("{agent} has been quiet"),
        "goal_paused" => format!("{agent}\u{2019}s goal needs you"),
        "pr_ci_failed" => "Pull request checks failed".to_string(),
        "pr_review_comments" => "New pull request review comments".to_string(),
        "mockup" => format!("{agent} needs a mockup decision"),
        "planning" => format!("{agent} drafted tickets"),
        "review" => "Ready for your review".to_string(),
        "dispatch" => format!("{agent} is waiting for dispatch"),
        "mention" => format!("{agent} mentioned you"),
        "suggestion" => format!("{agent} suggested a wiki edit"),
        "vm_dep_approval" => format!("{agent} needs a microVM package or capability"),
        _ => return None,
    };
    Some(s)
}

#[uniffi::export]
pub fn sh_ws_inbox_open_label(kind: String) -> String {
    match kind.as_str() {
        "workflow_gate" | "connector_approval" | "secret_approval" | "vm_dep_approval" => {
            "Review \u{2197}"
        }
        "scheduled" => "Open result \u{2197}",
        "goal_paused" => "Open goal \u{2197}",
        "planning" => "Review drafts \u{2197}",
        "suggestion" => "Review wiki edit \u{2197}",
        "review" | "dispatch" | "mention" => "Open ticket \u{2197}",
        _ => "Open \u{2197}",
    }
    .to_string()
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[uniffi::export]
pub fn sh_ws_inbox_with_mention(body: String, handle: String) -> String {
    let text = body.trim();
    if handle.is_empty() {
        return text.to_string();
    }
    let handle_lower = handle.to_ascii_lowercase();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (idx, &(byte_pos, ch)) in chars.iter().enumerate() {
        if ch != '@' {
            continue;
        }
        if idx > 0 {
            let prev = chars[idx - 1].1;
            if is_word_char(prev) || prev == '@' {
                continue;
            }
        }
        let after_at = &text[byte_pos + 1..];
        if after_at.len() >= handle.len() {
            let candidate = &after_at[..handle.len()];
            if candidate.to_ascii_lowercase() == handle_lower {
                let next_char = after_at[handle.len()..].chars().next();
                let boundary_ok = match next_char {
                    None => true,
                    Some(c) => !is_word_char(c) && c != '-',
                };
                if boundary_ok {
                    return text.to_string();
                }
            }
        }
    }
    format!("@{handle} {text}")
}

#[uniffi::export]
pub fn sh_ws_inbox_nav_action(
    command_kind: String,
    navigator_id: String,
    control_id: String,
    value: String,
) -> Option<ShWsInboxNavAction> {
    if navigator_id != "inbox" {
        return None;
    }
    match command_kind.as_str() {
        "navPicker" if control_id == "inbox-view" && (value == "open" || value == "done") => {
            Some(ShWsInboxNavAction::SelectView { view: value })
        }
        "navFilter" if control_id == "inbox-sort" && (value == "oldest" || value == "newest") => {
            Some(ShWsInboxNavAction::SelectSort { sort: value })
        }
        "navActivate" => {
            control_id
                .strip_prefix("item:")
                .map(|id| ShWsInboxNavAction::SelectItem {
                    item_id: id.to_string(),
                })
        }
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_ws_work_persona_hue(color_index: i64) -> String {
    let idx = color_index.rem_euclid(AGENT_HUES.len() as i64) as usize;
    AGENT_HUES[idx].to_string()
}

#[uniffi::export]
pub fn sh_ws_work_persona_match_id(
    personas: Vec<ShWsWorkPersonaInput>,
    id: Option<String>,
    handle: Option<String>,
    name: String,
) -> Option<String> {
    if personas.is_empty() {
        return None;
    }
    if let Some(ref target_id) = id
        && let Some(found) = personas.iter().find(|p| &p.id == target_id)
    {
        return Some(found.id.clone());
    }
    if let Some(ref target_handle) = handle
        && let Some(found) = personas.iter().find(|p| &p.id == target_handle)
    {
        return Some(found.id.clone());
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    personas
        .iter()
        .find(|p| p.name.trim().to_ascii_lowercase() == lower)
        .map(|p| p.id.clone())
}

#[uniffi::export]
pub fn sh_ws_work_persona_face(
    avatar_url: Option<String>,
    character_svg: Option<String>,
    prefer_character: bool,
) -> ShWsWorkPersonaFace {
    let photo = avatar_url.filter(|s| !s.is_empty());
    let character = character_svg.filter(|s| !s.is_empty());
    if prefer_character && let Some(svg) = character {
        return ShWsWorkPersonaFace::Character { svg };
    }
    if let Some(url) = photo {
        return ShWsWorkPersonaFace::Photo { url };
    }
    if let Some(svg) = character {
        return ShWsWorkPersonaFace::Character { svg };
    }
    ShWsWorkPersonaFace::Initial
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_urgency_and_sorting() {
        let items = vec![
            ShWsInboxItemInput {
                id: "m1".into(),
                kind_name: "mention".into(),
                created_at: "2026-11-07T11:55:00Z".into(),
                resolved: false,
                read: false,
            },
            ShWsInboxItemInput {
                id: "s1".into(),
                kind_name: "stalled".into(),
                created_at: "2026-11-07T11:20:00Z".into(),
                resolved: false,
                read: false,
            },
            ShWsInboxItemInput {
                id: "a2".into(),
                kind_name: "approval".into(),
                created_at: "2026-11-07T11:30:00Z".into(),
                resolved: false,
                read: false,
            },
            ShWsInboxItemInput {
                id: "a1".into(),
                kind_name: "approval".into(),
                created_at: "2026-11-07T11:00:00Z".into(),
                resolved: false,
                read: false,
            },
            ShWsInboxItemInput {
                id: "f1".into(),
                kind_name: "blocked".into(),
                created_at: "2026-11-07T07:00:00Z".into(),
                resolved: false,
                read: false,
            },
            ShWsInboxItemInput {
                id: "old".into(),
                kind_name: "approval".into(),
                created_at: "2026-11-07T10:30:00Z".into(),
                resolved: true,
                read: false,
            },
        ];
        let oldest = sh_ws_inbox_group(items.clone(), "open".into(), "oldest".into());
        assert_eq!(oldest[0].label, "Approvals");
        assert_eq!(oldest[0].item_ids, vec!["a1", "a2"]);
        assert_eq!(oldest[1].label, "Failed & stalled runs");
        assert_eq!(oldest[1].item_ids, vec!["f1", "s1"]);

        let newest = sh_ws_inbox_group(items.clone(), "open".into(), "newest".into());
        assert_eq!(newest[0].item_ids, vec!["a2", "a1"]);

        let done = sh_ws_inbox_group(items, "done".into(), "oldest".into());
        assert_eq!(done[0].item_ids, vec!["old"]);
    }

    #[test]
    fn selection_step_and_mentions() {
        assert_eq!(
            sh_ws_inbox_next_selection(vec!["a".into(), "c".into()], Some("b".into()), 1)
                .as_deref(),
            Some("c")
        );
        assert_eq!(
            sh_ws_inbox_step(vec!["a".into(), "b".into()], Some("b".into()), 1).as_deref(),
            Some("a")
        );
        assert_eq!(
            sh_ws_inbox_step(vec!["a".into(), "b".into()], Some("a".into()), -1).as_deref(),
            Some("b")
        );
        assert_eq!(
            sh_ws_inbox_with_mention("  yes, go ahead ".into(), "pike".into()),
            "@pike yes, go ahead"
        );
        assert_eq!(
            sh_ws_inbox_with_mention("thanks @Pike!".into(), "pike".into()),
            "thanks @Pike!"
        );
        assert_eq!(
            sh_ws_inbox_with_mention("ask @pike-2".into(), "pike".into()),
            "@pike ask @pike-2"
        );
    }

    #[test]
    fn ids_hrefs_and_persona_face() {
        assert_eq!(
            sh_ws_inbox_chat_id_from_href("/chat/abc-123?message=m1#top".into()).as_deref(),
            Some("abc-123")
        );
        assert_eq!(sh_ws_inbox_chat_id_from_href("/chat".into()), None);
        assert_eq!(sh_ws_work_persona_hue(-1), "echo");
        assert_eq!(
            sh_ws_work_persona_face(Some("https://a.png".into()), Some("<svg/>".into()), true),
            ShWsWorkPersonaFace::Character {
                svg: "<svg/>".into()
            }
        );
    }
}
