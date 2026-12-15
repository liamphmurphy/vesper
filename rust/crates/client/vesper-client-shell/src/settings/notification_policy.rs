//! Notification collection, quiet hours, alert filtering, grouping, and inline decision routing
//! (`NotificationPolicy.swift`).

use std::collections::{HashMap, HashSet};

use super::dock::is_uuid_str;
use super::native_settings::NOTIFICATION_KINDS;
use super::tray::ShSetInboxItemInput;

/// Generated desktop alert ready for Notification Center.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetDesktopAlert {
    pub title: String,
    pub body: String,
    pub href: String,
    pub signature: String,
    pub kind: String,
    pub item_id: String,
    pub run_id: Option<String>,
    pub agent_handle: Option<String>,
}

/// Output of `sh_set_notif_collect_new`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetCollectNotificationsResult {
    pub badge_count: i64,
    pub alerts: Vec<ShSetDesktopAlert>,
    pub seen: Vec<String>,
}

/// Quiet-hours configuration.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetQuietHours {
    pub enabled: bool,
    pub start: String,
    pub end: String,
}

/// Notification policy switches.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetNotificationPolicy {
    pub enabled: bool,
    pub kinds: HashMap<String, bool>,
    pub actions: bool,
    pub group_by_work: bool,
    pub run_finished: bool,
    pub sound: bool,
    pub quiet_hours: ShSetQuietHours,
}

/// Inline notification action.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetAlertAction {
    Decide { approve: String, decline: String },
    None,
}

/// API call descriptor for inline approve/decline actions.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetDecisionApiCall {
    pub path: String,
    pub decision_value: Option<String>,
}

const KIND_LABELS: &[(&str, &str)] = &[
    ("approval", "Approval needed"),
    ("question", "Question"),
    ("blocked", "Run failed"),
    ("stalled", "Run stalled"),
    ("pr_ci_failed", "CI failed"),
    ("pr_review_comments", "Review comments"),
    ("mockup", "Mockup review"),
    ("planning", "Proposal"),
    ("review", "Review ready"),
    ("dispatch", "Ready to start"),
    ("mention", "Mention"),
    ("suggestion", "Wiki edit"),
    ("workflow_gate", "Workflow gate"),
    ("scheduled", "Scheduled task"),
    ("connector_approval", "Connector approval"),
    ("secret_approval", "Secret approval"),
    ("vm_dep_approval", "VM dependency approval"),
    ("secret_expiring", "Secret expiring"),
    ("merged", "PR merged"),
    ("pr_approved", "PR approved"),
    ("budget_paused", "Budget paused"),
    ("goal_paused", "Goal paused"),
    ("space_memory_proposal", "Space memory"),
    ("skill_proposal", "Learned skill"),
];

#[uniffi::export]
pub fn sh_set_notif_kind_labels() -> HashMap<String, String> {
    KIND_LABELS
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn kind_label(kind: &str) -> &'static str {
    KIND_LABELS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, v)| *v)
        .unwrap_or("Vesper")
}

#[uniffi::export]
pub fn sh_set_notif_count_needs_you(items: Vec<ShSetInboxItemInput>) -> i64 {
    items
        .iter()
        .filter(|i| !i.resolved && !i.read && i.needs_you)
        .count() as i64
}

/// `""` for <=0, the count, or `"99+"`.
#[uniffi::export]
pub fn sh_set_notif_format_dock_badge(count: i64) -> String {
    if count <= 0 {
        String::new()
    } else if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

#[uniffi::export]
pub fn sh_set_notif_item_signature(id: String, created_at: String) -> String {
    format!("{id}:{created_at}")
}

/// Computes the current Needs-you badge count, newly triggered desktop alerts, and updated `seen` set.
#[uniffi::export]
pub fn sh_set_notif_collect_new(
    seen: Vec<String>,
    items: Vec<ShSetInboxItemInput>,
    baseline_initialized: bool,
) -> ShSetCollectNotificationsResult {
    let badge_count = items
        .iter()
        .filter(|i| !i.resolved && !i.read && i.needs_you)
        .count() as i64;
    let mut seen_set: HashSet<String> = seen.into_iter().collect();
    let mut alerts = Vec::new();

    for item in items {
        if item.resolved || item.read {
            continue;
        }
        let signature = format!("{}:{}", item.id, item.created_at);
        let inserted = seen_set.insert(signature.clone());
        if !baseline_initialized || !inserted {
            continue;
        }
        if !item.needs_you && !NOTIFICATION_KINDS.contains(&item.kind.as_str()) {
            continue;
        }
        let label = kind_label(&item.kind);
        let mut parts = Vec::new();
        if let Some(name) = item.agent_name.as_deref().filter(|s| !s.is_empty()) {
            parts.push(name.to_string());
        }
        if let Some(summary) = item
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(summary.to_string());
        }
        alerts.push(ShSetDesktopAlert {
            title: format!("{label}: {}", item.title),
            body: if parts.is_empty() {
                "Open in Vesper".into()
            } else {
                parts.join(" · ")
            },
            href: if item.href.is_empty() {
                "/inbox".into()
            } else {
                item.href
            },
            signature,
            kind: item.kind,
            item_id: item.id,
            run_id: item.run_id.filter(|s| !s.is_empty()),
            agent_handle: item.agent_handle.filter(|s| !s.is_empty()),
        });
    }

    ShSetCollectNotificationsResult {
        badge_count,
        alerts,
        seen: seen_set.into_iter().collect(),
    }
}

#[uniffi::export]
pub fn sh_set_notif_should_refresh_inbox(event_type: String) -> bool {
    if event_type == "reset" {
        return true;
    }
    if matches!(
        event_type.as_str(),
        "run.events" | "chat.delta" | "run.event"
    ) {
        return false;
    }
    let entity = event_type.split('.').next().unwrap_or("");
    matches!(
        entity,
        "inbox" | "run" | "approval" | "workflow" | "pr_feedback" | "scheduled" | "chat"
    )
}

fn parse_minutes(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.split_once(':')?;
    let h: i64 = h.parse().ok()?;
    let m: i64 = m.parse().ok()?;
    Some(h * 60 + m)
}

/// Checks whether local `(hour, minute)` falls inside `quiet`. Window may cross midnight; equal start/end means never quiet.
#[uniffi::export]
pub fn sh_set_notif_is_within_quiet_hours(hour: i64, minute: i64, quiet: ShSetQuietHours) -> bool {
    if !quiet.enabled {
        return false;
    }
    let (Some(start), Some(end)) = (parse_minutes(&quiet.start), parse_minutes(&quiet.end)) else {
        return false;
    };
    if start == end {
        return false;
    }
    let cur = hour * 60 + minute;
    if start < end {
        cur >= start && cur < end
    } else {
        cur >= start || cur < end
    }
}

/// Whether an alert should be displayed given policy switches and local `(hour, minute)`.
#[uniffi::export]
pub fn sh_set_notif_should_show_alert(
    kind: String,
    policy: ShSetNotificationPolicy,
    hour: i64,
    minute: i64,
) -> bool {
    if !policy.enabled {
        return false;
    }
    if sh_set_notif_is_within_quiet_hours(hour, minute, policy.quiet_hours) {
        return false;
    }
    if kind == "run_finished" {
        return policy.run_finished;
    }
    if kind == "scheduled" {
        return policy.run_finished && policy.kinds.get("scheduled").copied() != Some(false);
    }
    policy.kinds.get(&kind).copied() != Some(false)
}

#[uniffi::export]
pub fn sh_set_notif_alert_group_id(run_id: Option<String>, group_by_work: bool) -> Option<String> {
    if !group_by_work {
        return None;
    }
    run_id.filter(|s| !s.is_empty()).map(|r| format!("run:{r}"))
}

/// Computes the inline API call for approving or denying an inbox alert, or `None` if unsupported/invalid.
#[uniffi::export]
pub fn sh_set_notif_decision_request(
    kind: String,
    item_id: String,
    approve: bool,
) -> Option<ShSetDecisionApiCall> {
    let parts: Vec<&str> = item_id.split(':').collect();
    if parts.len() != 2 || !is_uuid_str(parts[1]) {
        return None;
    }
    let id = parts[1];
    match parts[0] {
        "approval" if kind == "approval" => Some(ShSetDecisionApiCall {
            path: format!(
                "/api/v1/approvals/{id}/{}",
                if approve { "approve" } else { "deny" }
            ),
            decision_value: None,
        }),
        "connector_approval" if kind == "connector_approval" => Some(ShSetDecisionApiCall {
            path: format!("/api/v1/connector-approvals/{id}"),
            decision_value: Some(if approve { "allow" } else { "deny" }.into()),
        }),
        "secret_approval" if kind == "secret_approval" => Some(ShSetDecisionApiCall {
            path: format!("/api/v1/api-secret-approvals/{id}"),
            decision_value: Some(if approve { "allow" } else { "deny" }.into()),
        }),
        _ => None,
    }
}

#[uniffi::export]
pub fn sh_set_notif_alert_action_for(
    kind: String,
    item_id: String,
    actions_enabled: bool,
) -> ShSetAlertAction {
    if !actions_enabled {
        return ShSetAlertAction::None;
    }
    if sh_set_notif_decision_request(kind, item_id, true).is_some() {
        ShSetAlertAction::Decide {
            approve: "Approve".into(),
            decline: "Decline".into(),
        }
    } else {
        ShSetAlertAction::None
    }
}

#[uniffi::export]
pub fn sh_set_notif_touch_id_scope_for_kind(kind: String) -> Option<String> {
    let s = match kind.as_str() {
        "approval" => "run_approvals",
        "connector_approval" => "connector_approvals",
        "secret_approval" => "secret_approvals",
        "vm_dep_approval" => "vm_capabilities",
        _ => return None,
    };
    Some(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPROVAL: &str = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    #[test]
    fn badge_quiet_hours_and_decision_routing() {
        assert_eq!(sh_set_notif_format_dock_badge(0), "");
        assert_eq!(sh_set_notif_format_dock_badge(99), "99");
        assert_eq!(sh_set_notif_format_dock_badge(140), "99+");

        let overnight = ShSetQuietHours {
            enabled: true,
            start: "22:00".into(),
            end: "08:00".into(),
        };
        assert!(sh_set_notif_is_within_quiet_hours(
            23,
            30,
            overnight.clone()
        ));
        assert!(sh_set_notif_is_within_quiet_hours(3, 0, overnight.clone()));
        assert!(!sh_set_notif_is_within_quiet_hours(8, 0, overnight));

        assert_eq!(
            sh_set_notif_decision_request("approval".into(), format!("approval:{APPROVAL}"), true),
            Some(ShSetDecisionApiCall {
                path: format!("/api/v1/approvals/{APPROVAL}/approve"),
                decision_value: None,
            })
        );
        assert_eq!(
            sh_set_notif_decision_request(
                "connector_approval".into(),
                format!("connector_approval:{APPROVAL}"),
                true
            ),
            Some(ShSetDecisionApiCall {
                path: format!("/api/v1/connector-approvals/{APPROVAL}"),
                decision_value: Some("allow".into()),
            })
        );
        assert!(
            sh_set_notif_decision_request("question".into(), format!("approval:{APPROVAL}"), true)
                .is_none()
        );
        assert_eq!(
            sh_set_notif_touch_id_scope_for_kind("approval".into()).as_deref(),
            Some("run_approvals")
        );
    }

    #[test]
    fn collect_baseline_and_sse_refresh() {
        let item = ShSetInboxItemInput {
            id: "item-1".into(),
            kind: "approval".into(),
            title: "Push".into(),
            summary: Some("Needs approval".into()),
            href: "/chat/1".into(),
            created_at: "2026-11-16T01:00:00Z".into(),
            resolved: false,
            read: false,
            needs_you: true,
            agent_name: Some("Meow".into()),
            agent_handle: Some("meow".into()),
            run_id: None,
        };
        let first = sh_set_notif_collect_new(vec![], vec![item.clone()], false);
        assert_eq!(first.badge_count, 1);
        assert!(first.alerts.is_empty());

        let second = sh_set_notif_collect_new(
            first.seen,
            vec![
                item,
                ShSetInboxItemInput {
                    id: "item-2".into(),
                    kind: "question".into(),
                    title: "Arch?".into(),
                    summary: Some("arm64?".into()),
                    href: "/chat/2".into(),
                    created_at: "2026-11-16T01:05:00Z".into(),
                    resolved: false,
                    read: false,
                    needs_you: true,
                    agent_name: Some("Tech Lead".into()),
                    agent_handle: None,
                    run_id: Some("r1".into()),
                },
            ],
            true,
        );
        assert_eq!(second.badge_count, 2);
        assert_eq!(second.alerts.len(), 1);
        assert_eq!(second.alerts[0].title, "Question: Arch?");
        assert_eq!(second.alerts[0].body, "Tech Lead · arm64?");

        assert!(sh_set_notif_should_refresh_inbox("reset".into()));
        assert!(!sh_set_notif_should_refresh_inbox("run.events".into()));
        assert!(sh_set_notif_should_refresh_inbox("run.updated".into()));
    }
}
