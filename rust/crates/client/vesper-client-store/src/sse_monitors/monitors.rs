//! Portable state reducers for `RunMonitor` and `InboxMonitor`:
//! - `RunMonitor`: detects live -> terminal run transitions, retries unresolved runs across up to
//!   3 polls, deduplicates notified run IDs, builds `SeDesktopAlert`s, and computes idle backoff.
//! - `InboxMonitor`: tracks baseline initialization and seen item signatures, computes dock badge
//!   counts/text, and emits `SeDesktopAlert`s for newly arriving notifiable items.

use std::collections::{HashMap, HashSet};

/// Minimal run fields needed by `RunMonitor` transition detection.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeRunSummary {
    pub id: String,
    pub state: String,
    pub purpose: String,
    pub work_title: Option<String>,
    pub outcome: Option<String>,
    pub agent_name: Option<String>,
}

/// Minimal inbox item fields needed by `InboxMonitor` diffing and alert formatting.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeInboxItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: Option<String>,
    pub href: String,
    pub created_at: String,
    pub resolved: bool,
    pub read: bool,
    pub needs_you: bool,
    pub agent_name: Option<String>,
    pub agent_handle: Option<String>,
    pub run_id: Option<String>,
}

/// Portable desktop notification payload produced by `RunMonitor` and `InboxMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeDesktopAlert {
    pub title: String,
    pub body: String,
    pub href: String,
    pub signature: String,
    pub kind: String,
    pub item_id: String,
    pub run_id: Option<String>,
    pub agent_handle: Option<String>,
}

/// Persistent reducer state for `RunMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct SeRunMonitorState {
    pub previous_live: Vec<SeRunSummary>,
    pub latest: Vec<SeRunSummary>,
    /// Runs that left the live list before their end state showed up, with how many polls waited.
    pub unresolved: HashMap<String, u32>,
    pub notified: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeRunMonitorDetectResult {
    pub alerts: Vec<SeDesktopAlert>,
    pub notified: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeRunMonitorReconcileResult {
    pub state: SeRunMonitorState,
    pub alerts: Vec<SeDesktopAlert>,
    pub is_idle: bool,
}

/// Persistent reducer state for `InboxMonitor`.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct SeInboxMonitorState {
    pub seen: Vec<String>,
    pub baseline_initialized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SeInboxMonitorReconcileResult {
    pub state: SeInboxMonitorState,
    pub badge_count: i64,
    pub badge_text: String,
    pub alerts: Vec<SeDesktopAlert>,
}

const STREAMED_EVENTS_HINT: &str = "run.events";
const MAX_UNRESOLVED_RETRIES: u32 = 3;

// MARK: RunMonitor

#[uniffi::export]
pub fn se_run_monitor_state_new() -> SeRunMonitorState {
    SeRunMonitorState::default()
}

/// Whether an SSE event type should trigger an immediate `RunMonitor` refresh.
#[uniffi::export]
pub fn se_run_monitor_should_refresh(event_type: String) -> bool {
    if matches!(event_type.as_str(), STREAMED_EVENTS_HINT | "run.event") {
        return false;
    }
    event_type == "reset" || event_type.split('.').next() == Some("run")
}

/// Finds runs that were live at the previous poll and have now ended in a terminal state,
/// returning one alert per eligible run and the updated deduplicated `notified` set.
#[uniffi::export]
pub fn se_run_monitor_detect_finished_runs(
    previous_live: Vec<SeRunSummary>,
    current_live: Vec<SeRunSummary>,
    recent: Vec<SeRunSummary>,
    notified: Vec<String>,
) -> SeRunMonitorDetectResult {
    let mut notified_set: HashSet<String> = notified.into_iter().collect();
    let alerts = detect_finished_runs(&previous_live, &current_live, &recent, &mut notified_set);
    let mut notified_out: Vec<String> = notified_set.into_iter().collect();
    notified_out.sort();
    SeRunMonitorDetectResult {
        alerts,
        notified: notified_out,
    }
}

/// Returns true when at least one previously-live alert-eligible run is absent from
/// `current_live`, meaning `RunMonitor` should fetch `state=all` to learn how it ended.
/// Chat and Space Coordinator turns settle to idle warm segments rather than emitting
/// `run_finished` alerts, so they never require a `state=all` fetch.
#[uniffi::export]
pub fn se_run_monitor_needs_recent_fetch(
    state: SeRunMonitorState,
    current_live: Vec<SeRunSummary>,
) -> bool {
    let live_ids: HashSet<&str> = current_live.iter().map(|r| r.id.as_str()).collect();
    state
        .previous_live
        .iter()
        .any(|r| is_alert_purpose(&r.purpose) && !live_ids.contains(r.id.as_str()))
}

/// Reconciles `RunMonitor` state against the latest `live` snapshot and optional `recent` page.
#[uniffi::export]
pub fn se_run_monitor_reconcile(
    mut state: SeRunMonitorState,
    current_live: Vec<SeRunSummary>,
    recent: Vec<SeRunSummary>,
) -> SeRunMonitorReconcileResult {
    let mut notified_set: HashSet<String> = state.notified.iter().cloned().collect();
    let alerts = detect_finished_runs(
        &state.previous_live,
        &current_live,
        &recent,
        &mut notified_set,
    );

    let live_ids: HashSet<&str> = current_live.iter().map(|r| r.id.as_str()).collect();
    let mut next = current_live.clone();
    for before in &state.previous_live {
        if live_ids.contains(before.id.as_str())
            || notified_set.contains(&before.id)
            || !is_alert_purpose(&before.purpose)
        {
            state.unresolved.remove(&before.id);
            continue;
        }
        let tries = state.unresolved.get(&before.id).copied().unwrap_or(0) + 1;
        if tries <= MAX_UNRESOLVED_RETRIES {
            state.unresolved.insert(before.id.clone(), tries);
            next.push(before.clone());
        } else {
            state.unresolved.remove(&before.id);
        }
    }

    state.previous_live = next;
    state.latest = current_live;
    let mut notified_out: Vec<String> = notified_set.into_iter().collect();
    notified_out.sort();
    state.notified = notified_out;
    let is_idle = state.latest.is_empty() && state.unresolved.is_empty();

    SeRunMonitorReconcileResult {
        state,
        alerts,
        is_idle,
    }
}

/// Active poll interval while runs are live or resolving, backed off while idle.
#[uniffi::export]
pub fn se_run_monitor_poll_interval_ms(
    state: SeRunMonitorState,
    poll_interval_ms: u64,
    idle_poll_interval_ms: u64,
) -> u64 {
    if state.latest.is_empty() && state.unresolved.is_empty() {
        idle_poll_interval_ms
    } else {
        poll_interval_ms
    }
}

fn is_terminal_state(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "blocked" | "cancelled")
}

fn is_alert_purpose(purpose: &str) -> bool {
    matches!(purpose, "planning" | "research" | "workflow")
}

fn detect_finished_runs(
    previous_live: &[SeRunSummary],
    current_live: &[SeRunSummary],
    recent: &[SeRunSummary],
    notified: &mut HashSet<String>,
) -> Vec<SeDesktopAlert> {
    let live_ids: HashSet<&str> = current_live.iter().map(|r| r.id.as_str()).collect();
    let mut recent_by_id: HashMap<&str, &SeRunSummary> = HashMap::with_capacity(recent.len());
    for r in recent {
        recent_by_id.insert(r.id.as_str(), r);
    }

    let mut alerts = Vec::new();
    for before in previous_live {
        let id = before.id.as_str();
        if live_ids.contains(id) || notified.contains(id) {
            continue;
        }
        let Some(after) = recent_by_id.get(id).copied() else {
            continue;
        };
        if !is_terminal_state(&after.state) {
            continue;
        }
        notified.insert(before.id.clone());
        let purpose = if after.purpose.is_empty() {
            before.purpose.as_str()
        } else {
            after.purpose.as_str()
        };
        if after.state == "cancelled" || !is_alert_purpose(purpose) {
            continue;
        }
        let what = after
            .work_title
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| before.work_title.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("Run");
        let verb = match after.state.as_str() {
            "completed" => "Run finished",
            "blocked" => "Run blocked",
            _ => "Run failed",
        };
        let mut body_parts: Vec<&str> = Vec::new();
        if let Some(name) = after.agent_name.as_deref().filter(|s| !s.is_empty()) {
            body_parts.push(name);
        }
        if let Some(outcome) = after
            .outcome
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body_parts.push(outcome);
        }
        let body = if body_parts.is_empty() {
            "Open in Vesper".to_owned()
        } else {
            body_parts.join(" · ")
        };

        alerts.push(SeDesktopAlert {
            title: format!("{verb}: {what}"),
            body,
            href: format!("/runs/{id}"),
            signature: format!("run_finished:{id}"),
            kind: "run_finished".to_owned(),
            item_id: String::new(),
            run_id: Some(before.id.clone()),
            agent_handle: None,
        });
    }
    alerts
}

// MARK: InboxMonitor

#[uniffi::export]
pub fn se_inbox_monitor_state_new() -> SeInboxMonitorState {
    SeInboxMonitorState::default()
}

/// Whether an SSE event type should trigger an immediate `InboxMonitor` refresh.
#[uniffi::export]
pub fn se_inbox_monitor_should_refresh(event_type: String) -> bool {
    if event_type == "reset" {
        return true;
    }
    if matches!(
        event_type.as_str(),
        STREAMED_EVENTS_HINT | "chat.delta" | "run.event"
    ) {
        return false;
    }
    let entity = event_type.split('.').next().unwrap_or("");
    matches!(
        entity,
        "inbox" | "run" | "approval" | "workflow" | "pr_feedback" | "scheduled" | "chat"
    )
}

/// Formats a dock badge count (`""` for `<= 0`, `"99+"` for `> 99`, otherwise decimal).
#[uniffi::export]
pub fn se_inbox_monitor_format_dock_badge(count: i64) -> String {
    format_dock_badge(count)
}

/// Reconciles `InboxMonitor` state against the latest inbox items.
///
/// The first poll establishes a baseline (recording open items in `seen` without emitting alerts).
/// Subsequent polls emit one `SeDesktopAlert` for each unseen, unread, unresolved item that either
/// has `needs_you = true` or belongs to a notifiable kind.
#[uniffi::export]
pub fn se_inbox_monitor_reconcile(
    mut state: SeInboxMonitorState,
    items: Vec<SeInboxItem>,
) -> SeInboxMonitorReconcileResult {
    let badge_count = items
        .iter()
        .filter(|item| !item.resolved && !item.read && item.needs_you)
        .count() as i64;
    let badge_text = format_dock_badge(badge_count);

    let mut seen_set: HashSet<String> = state.seen.iter().cloned().collect();
    let mut alerts = Vec::new();
    let baseline_initialized = state.baseline_initialized;

    for item in &items {
        if item.resolved || item.read {
            continue;
        }
        let signature = format!("{}:{}", item.id, item.created_at);
        let newly_inserted = seen_set.insert(signature.clone());
        if !baseline_initialized || !newly_inserted {
            continue;
        }
        if !item.needs_you && !is_notifiable_kind(&item.kind) {
            continue;
        }
        let label = kind_label(&item.kind).unwrap_or("Vesper");
        let mut parts: Vec<&str> = Vec::new();
        if let Some(name) = item.agent_name.as_deref().filter(|s| !s.is_empty()) {
            parts.push(name);
        }
        if let Some(summary) = item
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(summary);
        }
        let body = if parts.is_empty() {
            "Open in Vesper".to_owned()
        } else {
            parts.join(" · ")
        };
        let href = if item.href.is_empty() {
            "/inbox".to_owned()
        } else {
            item.href.clone()
        };
        let run_id = item
            .run_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let agent_handle = item
            .agent_handle
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        alerts.push(SeDesktopAlert {
            title: format!("{label}: {}", item.title),
            body,
            href,
            signature,
            kind: item.kind.clone(),
            item_id: item.id.clone(),
            run_id,
            agent_handle,
        });
    }

    let mut seen_out: Vec<String> = seen_set.into_iter().collect();
    seen_out.sort();
    state.seen = seen_out;
    state.baseline_initialized = true;

    SeInboxMonitorReconcileResult {
        state,
        badge_count,
        badge_text,
        alerts,
    }
}

fn format_dock_badge(count: i64) -> String {
    if count <= 0 {
        String::new()
    } else if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

fn is_notifiable_kind(kind: &str) -> bool {
    matches!(
        kind,
        "approval"
            | "question"
            | "blocked"
            | "stalled"
            | "pr_ci_failed"
            | "pr_review_comments"
            | "mockup"
            | "planning"
            | "review"
            | "workflow_gate"
            | "connector_approval"
            | "secret_approval"
            | "vm_dep_approval"
            | "scheduled"
            | "merged"
            | "pr_approved"
    )
}

fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "approval" => "Approval needed",
        "question" => "Question",
        "blocked" => "Run failed",
        "stalled" => "Run stalled",
        "pr_ci_failed" => "CI failed",
        "pr_review_comments" => "Review comments",
        "mockup" => "Mockup review",
        "planning" => "Proposal",
        "review" => "Review ready",
        "dispatch" => "Ready to start",
        "mention" => "Mention",
        "suggestion" => "Wiki edit",
        "workflow_gate" => "Workflow gate",
        "scheduled" => "Scheduled task",
        "connector_approval" => "Connector approval",
        "secret_approval" => "Secret approval",
        "vm_dep_approval" => "VM dependency approval",
        "secret_expiring" => "Secret expiring",
        "merged" => "PR merged",
        "pr_approved" => "PR approved",
        "budget_paused" => "Budget paused",
        "goal_paused" => "Goal paused",
        "space_memory_proposal" => "Space memory",
        "skill_proposal" => "Learned skill",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_run(id: &str) -> SeRunSummary {
        SeRunSummary {
            id: id.into(),
            state: "running".into(),
            purpose: "workflow".into(),
            work_title: Some(format!("Work {id}")),
            outcome: None,
            agent_name: Some("Pike".into()),
        }
    }

    fn mk_inbox(id: &str, kind: &str, title: &str, needs_you: bool) -> SeInboxItem {
        SeInboxItem {
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            summary: None,
            href: "/inbox".into(),
            created_at: "2026-11-16T00:00:00Z".into(),
            resolved: false,
            read: false,
            needs_you,
            agent_name: None,
            agent_handle: None,
            run_id: None,
        }
    }

    #[test]
    fn run_monitor_detects_finished_dedups_and_skips_chat_and_cancelled() {
        let mut c_run = mk_run("c");
        c_run.purpose = "chat".into();
        let prev = vec![
            mk_run("a"),
            mk_run("b"),
            c_run.clone(),
            mk_run("d"),
            mk_run("e"),
        ];
        let live = vec![mk_run("e")];
        let recent = vec![
            SeRunSummary {
                state: "completed".into(),
                outcome: Some("Opened PR #1".into()),
                ..mk_run("a")
            },
            SeRunSummary {
                state: "failed".into(),
                ..mk_run("b")
            },
            SeRunSummary {
                state: "completed".into(),
                ..c_run
            },
            SeRunSummary {
                state: "cancelled".into(),
                ..mk_run("d")
            },
        ];

        let res =
            se_run_monitor_detect_finished_runs(prev.clone(), live.clone(), recent.clone(), vec![]);
        let titles: Vec<&str> = res.alerts.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, vec!["Run finished: Work a", "Run failed: Work b"]);
        assert_eq!(res.alerts[0].href, "/runs/a");
        assert_eq!(res.alerts[0].kind, "run_finished");
        assert!(res.alerts[0].body.contains("Opened PR #1"));
        assert!(res.notified.contains(&"c".to_owned()));
        assert!(res.notified.contains(&"d".to_owned()));

        let res2 = se_run_monitor_detect_finished_runs(prev, live, recent, res.notified);
        assert!(res2.alerts.is_empty(), "must never alert twice");
    }

    #[test]
    fn run_monitor_retries_unresolved_runs_for_three_polls_then_drops() {
        let s0 = se_run_monitor_state_new();
        let r1 = se_run_monitor_reconcile(s0, vec![mk_run("a")], vec![]);
        assert!(!r1.is_idle);
        assert!(se_run_monitor_needs_recent_fetch(r1.state.clone(), vec![]));

        // Poll 1 without "a" in recent: stays unresolved (tries=1), still not idle.
        let r2 = se_run_monitor_reconcile(r1.state, vec![], vec![]);
        assert!(r2.alerts.is_empty());
        assert!(!r2.is_idle);
        assert_eq!(r2.state.unresolved.get("a"), Some(&1));

        // Poll 2: end state arrives as blocked.
        let blocked = SeRunSummary {
            state: "blocked".into(),
            ..mk_run("a")
        };
        let r3 = se_run_monitor_reconcile(r2.state, vec![], vec![blocked]);
        assert_eq!(r3.alerts.len(), 1);
        assert_eq!(r3.alerts[0].title, "Run blocked: Work a");
        assert!(r3.is_idle);
        assert!(r3.state.unresolved.is_empty());
        assert_eq!(
            se_run_monitor_poll_interval_ms(r3.state, 20_000, 60_000),
            60_000
        );

        // Unresolved run that never shows up in recent is dropped after 3 polls.
        let mut st =
            se_run_monitor_reconcile(se_run_monitor_state_new(), vec![mk_run("z")], vec![]).state;
        for tries in 1..=3 {
            let step = se_run_monitor_reconcile(st, vec![], vec![]);
            assert_eq!(step.state.unresolved.get("z"), Some(&tries));
            st = step.state;
        }
        let final_step = se_run_monitor_reconcile(st, vec![], vec![]);
        assert!(final_step.state.unresolved.is_empty());
        assert!(final_step.is_idle);
    }

    #[test]
    fn run_monitor_should_refresh_filters_events() {
        assert!(se_run_monitor_should_refresh("reset".into()));
        assert!(se_run_monitor_should_refresh("run.updated".into()));
        assert!(!se_run_monitor_should_refresh("run.events".into()));
        assert!(!se_run_monitor_should_refresh("run.event".into()));
        assert!(!se_run_monitor_should_refresh("chat.updated".into()));
    }

    #[test]
    fn run_monitor_settling_chat_and_coordinator_turns_skips_recent_fetch_and_idles_immediately() {
        let mut chat = mk_run("chat-1");
        chat.purpose = "chat".into();
        let mut coord = mk_run("coord-1");
        coord.purpose = "space_coordinator".into();

        let r1 = se_run_monitor_reconcile(se_run_monitor_state_new(), vec![chat, coord], vec![]);
        assert!(!r1.is_idle);
        assert_eq!(
            se_run_monitor_poll_interval_ms(r1.state.clone(), 20_000, 60_000),
            20_000
        );
        assert!(!se_run_monitor_needs_recent_fetch(r1.state.clone(), vec![]));

        let r2 = se_run_monitor_reconcile(r1.state, vec![], vec![]);
        assert!(r2.alerts.is_empty());
        assert!(r2.state.unresolved.is_empty());
        assert!(r2.is_idle);
        assert_eq!(
            se_run_monitor_poll_interval_ms(r2.state, 20_000, 60_000),
            60_000
        );
    }

    #[test]
    fn inbox_monitor_baseline_diffing_badges_and_event_filter() {
        let s0 = se_inbox_monitor_state_new();
        let a = mk_inbox("a", "approval", "Initial", true);
        let mut b = mk_inbox("b", "blocked", "Build failed", true);
        b.summary = Some("Exit 1".into());
        b.href = "/runs/99".into();
        b.created_at = "2026-11-16T00:02:00Z".into();

        // Baseline suppresses alerts for pre-existing items.
        let r1 = se_inbox_monitor_reconcile(s0, vec![a.clone()]);
        assert_eq!(r1.badge_count, 1);
        assert_eq!(r1.badge_text, "1");
        assert!(r1.alerts.is_empty());
        assert!(r1.state.baseline_initialized);

        // Second poll emits alert only for new item `b`.
        let r2 = se_inbox_monitor_reconcile(r1.state, vec![a.clone(), b.clone()]);
        assert_eq!(r2.badge_count, 2);
        assert_eq!(r2.badge_text, "2");
        assert_eq!(r2.alerts.len(), 1);
        assert_eq!(r2.alerts[0].title, "Run failed: Build failed");
        assert_eq!(r2.alerts[0].body, "Exit 1");
        assert_eq!(r2.alerts[0].href, "/runs/99");

        // Re-polling same items emits no duplicate alerts.
        let r3 = se_inbox_monitor_reconcile(r2.state, vec![a, b]);
        assert!(r3.alerts.is_empty());

        assert_eq!(se_inbox_monitor_format_dock_badge(0), "");
        assert_eq!(se_inbox_monitor_format_dock_badge(42), "42");
        assert_eq!(se_inbox_monitor_format_dock_badge(100), "99+");

        assert!(se_inbox_monitor_should_refresh("reset".into()));
        assert!(se_inbox_monitor_should_refresh("inbox.updated".into()));
        assert!(se_inbox_monitor_should_refresh("scheduled.updated".into()));
        assert!(!se_inbox_monitor_should_refresh("run.events".into()));
        assert!(!se_inbox_monitor_should_refresh("chat.delta".into()));
        assert!(!se_inbox_monitor_should_refresh("run.event".into()));
        assert!(!se_inbox_monitor_should_refresh("video.updated".into()));
    }
}
