//! Inbox tray grouping, urgency ranking, actions, and API requests (`Model/InboxTray.swift`).

use super::common::{ShBrApiCall, parse_iso8601_utc_millis};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrInboxTrayTab {
    Needs,
    Updates,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrInboxTrayAction {
    Approve,
    Reply,
    Dispatch,
    Open { label: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrInboxItemMeta {
    pub index: i64,
    pub id: String,
    pub kind: String,
    pub created_at: String,
    pub resolved: bool,
    pub read: bool,
    pub needs_you: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrInboxTrayOrder {
    pub needs_indices: Vec<i64>,
    pub updates_indices: Vec<i64>,
    pub unread_ids: Vec<String>,
}

const GROUPS: &[&[&str]] = &[
    &[
        "approval",
        "connector_approval",
        "secret_approval",
        "vm_dep_approval",
        "budget_paused",
        "goal_paused",
    ],
    &["secret_expiring"],
    &["scheduled"],
    &["question"],
    &["blocked", "stalled"],
    &["pr_ci_failed", "pr_review_comments"],
    &["space_memory_proposal", "skill_proposal"],
    &["mockup"],
    &["planning"],
    &["review"],
    &["dispatch"],
    &["mention"],
    &["suggestion"],
    &["merged"],
    &["pr_approved"],
];

fn kind_rank_str(kind: &str) -> i64 {
    GROUPS
        .iter()
        .position(|g| g.contains(&kind))
        .unwrap_or(GROUPS.len()) as i64
}

#[uniffi::export]
pub fn sh_br_inbox_kind_rank(kind: String) -> i64 {
    kind_rank_str(&kind)
}

#[uniffi::export]
pub fn sh_br_inbox_is_open(resolved: bool, read: bool) -> bool {
    !resolved && !read
}

#[uniffi::export]
pub fn sh_br_inbox_should_mark_read(
    resolved: bool,
    read: bool,
    needs_you: bool,
    kind: String,
) -> bool {
    !resolved && !read && (!needs_you || kind == "mention")
}

#[uniffi::export]
pub fn sh_br_inbox_partition_items(
    items: Vec<ShBrInboxItemMeta>,
    updates_limit: i64,
) -> ShBrInboxTrayOrder {
    let parse_age = |s: &str| parse_iso8601_utc_millis(s).unwrap_or(i64::MIN);

    let mut needs: Vec<&ShBrInboxItemMeta> = items
        .iter()
        .filter(|i| i.needs_you && !i.resolved && !i.read)
        .collect();
    needs.sort_by(|a, b| {
        kind_rank_str(&a.kind)
            .cmp(&kind_rank_str(&b.kind))
            .then_with(|| parse_age(&a.created_at).cmp(&parse_age(&b.created_at)))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut updates: Vec<&ShBrInboxItemMeta> = items
        .iter()
        .filter(|i| !i.needs_you && !i.resolved && !i.read)
        .collect();
    updates.sort_by(|a, b| {
        parse_age(&b.created_at)
            .cmp(&parse_age(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let cap = updates_limit.max(0) as usize;
    updates.truncate(cap);

    let needs_indices = needs.iter().map(|i| i.index).collect();
    let updates_indices = updates.iter().map(|i| i.index).collect();
    let unread_ids = updates.iter().map(|i| i.id.clone()).collect();

    ShBrInboxTrayOrder {
        needs_indices,
        updates_indices,
        unread_ids,
    }
}

#[uniffi::export(default(has_run = true))]
pub fn sh_br_inbox_action(kind: String, has_run: bool) -> ShBrInboxTrayAction {
    if kind == "approval" {
        return ShBrInboxTrayAction::Approve;
    }
    if kind == "question" && has_run {
        return ShBrInboxTrayAction::Reply;
    }
    if kind == "dispatch" {
        return ShBrInboxTrayAction::Dispatch;
    }
    let label = match kind.as_str() {
        "review" | "mockup" => "Open review",
        "planning" => "Review plan",
        "suggestion" => "Review edit",
        "workflow_gate" | "connector_approval" | "secret_approval" | "vm_dep_approval" => "Review",
        "secret_expiring" => "Replace",
        "pr_approved" => "Open on GitHub",
        "pr_ci_failed" => "Fix CI",
        "pr_review_comments" => "Address comments",
        "blocked" | "stalled" => "Open run",
        "scheduled" => "Open chat",
        "budget_paused" => "Review budget",
        "goal_paused" => "Review goal",
        "space_memory_proposal" => "Review memory",
        "skill_proposal" => "Review skill",
        _ => "Open",
    };
    ShBrInboxTrayAction::Open {
        label: label.to_string(),
    }
}

#[uniffi::export]
pub fn sh_br_inbox_default_tab(needs_empty: bool, unread_empty: bool) -> ShBrInboxTrayTab {
    if needs_empty && !unread_empty {
        ShBrInboxTrayTab::Updates
    } else {
        ShBrInboxTrayTab::Needs
    }
}

#[uniffi::export]
pub fn sh_br_inbox_is_external_href(href: String) -> bool {
    href.starts_with("http://") || href.starts_with("https://")
}

#[uniffi::export]
pub fn sh_br_inbox_read_request(item_id: String) -> ShBrApiCall {
    ShBrApiCall {
        method: "POST".to_string(),
        path: "/api/v1/inbox/read".to_string(),
        body_json: serde_json::json!({ "id": item_id }).to_string(),
    }
}

#[uniffi::export]
pub fn sh_br_inbox_read_all_request(item_ids: Vec<String>) -> ShBrApiCall {
    ShBrApiCall {
        method: "POST".to_string(),
        path: "/api/v1/inbox/read-all".to_string(),
        body_json: serde_json::json!({ "ids": item_ids }).to_string(),
    }
}

#[uniffi::export]
pub fn sh_br_inbox_unread_all_request(item_ids: Vec<String>) -> ShBrApiCall {
    ShBrApiCall {
        method: "POST".to_string(),
        path: "/api/v1/inbox/unread-all".to_string(),
        body_json: serde_json::json!({ "ids": item_ids }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(
        index: i64,
        id: &str,
        kind: &str,
        created_at: &str,
        needs_you: bool,
        resolved: bool,
        read: bool,
    ) -> ShBrInboxItemMeta {
        ShBrInboxItemMeta {
            index,
            id: id.into(),
            kind: kind.into(),
            created_at: created_at.into(),
            resolved,
            read,
            needs_you,
        }
    }

    #[test]
    fn partition_orders_needs_and_updates() {
        let items = vec![
            mk(
                0,
                "a2",
                "approval",
                "2026-11-07T11:30:00Z",
                true,
                false,
                false,
            ),
            mk(
                1,
                "a1",
                "approval",
                "2026-11-07T11:00:00Z",
                true,
                false,
                false,
            ),
            mk(
                2,
                "q1",
                "question",
                "2026-11-07T11:50:00Z",
                true,
                false,
                false,
            ),
            mk(
                3,
                "m-ask",
                "mention",
                "2026-11-07T11:55:00Z",
                true,
                false,
                false,
            ),
            mk(
                4,
                "gate",
                "workflow_gate",
                "2026-11-07T11:58:00Z",
                true,
                false,
                false,
            ),
            mk(
                5,
                "done",
                "approval",
                "2026-11-07T10:30:00Z",
                true,
                true,
                false,
            ),
            mk(
                6,
                "m-fyi",
                "mention",
                "2026-11-07T11:40:00Z",
                false,
                false,
                false,
            ),
            mk(
                7,
                "pr",
                "pr_approved",
                "2026-11-07T11:10:00Z",
                false,
                false,
                true,
            ),
            mk(
                8,
                "sched",
                "scheduled",
                "2026-11-07T11:59:00Z",
                false,
                false,
                false,
            ),
        ];
        let order = sh_br_inbox_partition_items(items.clone(), 30);
        assert_eq!(order.needs_indices, vec![1, 0, 2, 3, 4]);
        assert_eq!(order.updates_indices, vec![8, 6]);
        assert_eq!(order.unread_ids, vec!["sched", "m-fyi"]);
        assert_eq!(
            sh_br_inbox_partition_items(items, 1).updates_indices,
            vec![8]
        );
    }

    #[test]
    fn actions_href_and_read_rules() {
        assert_eq!(
            sh_br_inbox_action("approval".into(), true),
            ShBrInboxTrayAction::Approve
        );
        assert_eq!(
            sh_br_inbox_action("question".into(), true),
            ShBrInboxTrayAction::Reply
        );
        assert_eq!(
            sh_br_inbox_action("question".into(), false),
            ShBrInboxTrayAction::Open {
                label: "Open".into()
            }
        );
        assert_eq!(
            sh_br_inbox_action("pr_ci_failed".into(), true),
            ShBrInboxTrayAction::Open {
                label: "Fix CI".into()
            }
        );
        assert!(sh_br_inbox_is_external_href(
            "https://github.com/o/r/pull/1".into()
        ));
        assert!(!sh_br_inbox_is_external_href("/tickets/WEB-4".into()));
        assert!(sh_br_inbox_should_mark_read(
            false,
            false,
            true,
            "mention".into()
        ));
        assert!(!sh_br_inbox_should_mark_read(
            false,
            false,
            true,
            "approval".into()
        ));
        assert_eq!(
            sh_br_inbox_read_request("x".into()).path,
            "/api/v1/inbox/read"
        );
    }
}
