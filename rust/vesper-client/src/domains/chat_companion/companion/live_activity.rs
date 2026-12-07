//! Live Activity state, progress, reconciliation, token API calls, and deep-link logic
//! (`CompanionLiveActivityLogic.swift`).

use std::collections::{HashMap, HashSet};

use super::activity::{
    cc_comp_activity_harness_symbol, cc_comp_activity_needs_attention, cc_comp_activity_run_title,
    cc_comp_activity_state_label,
};
use super::time::{
    clip_chars, is_live_run_state, is_terminal_run_state, is_uuid, parse_rfc3339_epoch_secs,
    rfc3339_epoch_or_zero,
};

pub const CHAT_GRACE_PERIOD_SECONDS: f64 = 4.0;
pub const MAX_CONCURRENT_LOCAL_ACTIVITIES: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompApiCall {
    pub method: String,
    pub path: String,
    pub body_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompLiveActivityAttributes {
    pub run_id: String,
    pub title: String,
    pub harness: String,
    pub agent_name: String,
    pub purpose: String,
    pub chat_id: Option<String>,
    pub started_at_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompLiveActivityState {
    pub state: String,
    pub status_label: String,
    pub current_step: String,
    pub tool_calls: i64,
    pub steps_done: i64,
    pub steps_total: i64,
    pub needs_attention: bool,
    pub updated_at_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompExistingActivitySnapshot {
    pub activity_id: String,
    pub run_id: String,
    pub is_terminal: bool,
    pub updated_at_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompPlanStepInput {
    pub state: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompRunSnapshot {
    pub id: String,
    pub state: String,
    pub purpose: String,
    pub wait_reason: Option<String>,
    pub work_title: Option<String>,
    pub harness: String,
    pub agent_name: String,
    pub chat_id: Option<String>,
    pub started_at: String,
    pub tool_calls: i64,
    pub plan: Vec<CcCompPlanStepInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompPrimaryActivityMapping {
    pub run_id: String,
    pub activity_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompReconcilePlan {
    pub finished_activities_to_end: Vec<CcCompExistingActivitySnapshot>,
    pub duplicate_activities_to_end: Vec<CcCompExistingActivitySnapshot>,
    pub primary_activity_by_run_id: Vec<CcCompPrimaryActivityMapping>,
    pub run_ids_to_start: Vec<String>,
    pub remaining_live_count: i64,
}

#[uniffi::export]
pub fn cc_comp_live_activity_is_terminal(state: String) -> bool {
    is_terminal_run_state(&state)
}

#[uniffi::export]
pub fn cc_comp_live_activity_progress_fraction(steps_done: i64, steps_total: i64) -> Option<f64> {
    if steps_total <= 0 {
        return None;
    }
    let ratio = (steps_done as f64) / (steps_total as f64);
    Some(ratio.clamp(0.0, 1.0))
}

#[uniffi::export]
pub fn cc_comp_live_activity_should_track_locally(
    run: CcCompRunSnapshot,
    now_epoch_secs: f64,
) -> bool {
    should_track_locally_ref(&run, now_epoch_secs)
}

fn should_track_locally_ref(run: &CcCompRunSnapshot, now_epoch_secs: f64) -> bool {
    if !is_live_run_state(&run.state) {
        return false;
    }
    if run.purpose != "chat" {
        return true;
    }
    if run.tool_calls > 0
        || !run.plan.is_empty()
        || cc_comp_activity_needs_attention(run.state.clone(), run.wait_reason.clone())
    {
        return true;
    }
    let Some(started) = parse_rfc3339_epoch_secs(&run.started_at) else {
        return false;
    };
    (now_epoch_secs - started) >= CHAT_GRACE_PERIOD_SECONDS
}

#[uniffi::export]
pub fn cc_comp_live_activity_plan_reconcile(
    existing: Vec<CcCompExistingActivitySnapshot>,
    live_runs: Vec<CcCompRunSnapshot>,
    now_epoch_secs: f64,
    max_concurrent: i64,
) -> CcCompReconcilePlan {
    let live_run_ids: HashSet<&str> = live_runs.iter().map(|r| r.id.as_str()).collect();

    let mut grouped: HashMap<String, Vec<CcCompExistingActivitySnapshot>> = HashMap::new();
    let mut run_id_order: Vec<String> = Vec::new();
    for snapshot in existing {
        if !grouped.contains_key(&snapshot.run_id) {
            run_id_order.push(snapshot.run_id.clone());
        }
        grouped
            .entry(snapshot.run_id.clone())
            .or_default()
            .push(snapshot);
    }

    let mut finished_to_end: Vec<CcCompExistingActivitySnapshot> = Vec::new();
    let mut duplicates_to_end: Vec<CcCompExistingActivitySnapshot> = Vec::new();
    let mut primary_map: HashMap<String, String> = HashMap::new();
    let mut primary_list: Vec<CcCompPrimaryActivityMapping> = Vec::new();
    let mut remaining_live_count: i64 = 0;

    for run_id in run_id_order {
        let Some(group) = grouped.get(&run_id) else {
            continue;
        };
        if group.is_empty() {
            continue;
        }
        if !live_run_ids.contains(run_id.as_str()) {
            for item in group {
                if !item.is_terminal {
                    finished_to_end.push(item.clone());
                }
            }
            continue;
        }

        // Prefer non-terminal, then newest updated_at_epoch, breaking ties by first observed index.
        let mut primary_idx = 0usize;
        for idx in 1..group.len() {
            let best = &group[primary_idx];
            let cand = &group[idx];
            let cand_better = if best.is_terminal != cand.is_terminal {
                best.is_terminal && !cand.is_terminal
            } else if best.updated_at_epoch != cand.updated_at_epoch {
                cand.updated_at_epoch > best.updated_at_epoch
            } else {
                false
            };
            if cand_better {
                primary_idx = idx;
            }
        }

        let primary = &group[primary_idx];
        primary_map.insert(run_id.clone(), primary.activity_id.clone());
        primary_list.push(CcCompPrimaryActivityMapping {
            run_id: run_id.clone(),
            activity_id: primary.activity_id.clone(),
        });
        if !primary.is_terminal {
            remaining_live_count += 1;
        }

        for (idx, item) in group.iter().enumerate() {
            if idx != primary_idx {
                duplicates_to_end.push(item.clone());
            }
        }
    }

    let mut candidates: Vec<&CcCompRunSnapshot> = live_runs
        .iter()
        .filter(|r| should_track_locally_ref(r, now_epoch_secs))
        .collect();
    candidates.sort_by(|a, b| {
        let wa = cc_comp_activity_needs_attention(a.state.clone(), a.wait_reason.clone());
        let wb = cc_comp_activity_needs_attention(b.state.clone(), b.wait_reason.clone());
        if wa != wb {
            return wb.cmp(&wa);
        }
        let ea = rfc3339_epoch_or_zero(Some(&a.started_at));
        let eb = rfc3339_epoch_or_zero(Some(&b.started_at));
        eb.partial_cmp(&ea).unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut available_slots = (max_concurrent - remaining_live_count).max(0);
    let mut run_ids_to_start = Vec::new();
    for run in candidates {
        if primary_map.contains_key(&run.id) {
            continue;
        }
        if available_slots <= 0 {
            break;
        }
        run_ids_to_start.push(run.id.clone());
        available_slots -= 1;
    }

    CcCompReconcilePlan {
        finished_activities_to_end: finished_to_end,
        duplicate_activities_to_end: duplicates_to_end,
        primary_activity_by_run_id: primary_list,
        run_ids_to_start,
        remaining_live_count,
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_register_start_token_request(
    token: String,
    environment: String,
) -> CcCompApiCall {
    let body = serde_json::json!({
        "token": token,
        "environment": environment,
    });
    CcCompApiCall {
        method: "PUT".to_string(),
        path: "/api/v1/companion/live-activity-start-token".to_string(),
        body_json: body.to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_clear_start_token_request() -> CcCompApiCall {
    CcCompApiCall {
        method: "DELETE".to_string(),
        path: "/api/v1/companion/live-activity-start-token".to_string(),
        body_json: "{}".to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_register_activity_token_request(
    run_id: String,
    token: String,
) -> Option<CcCompApiCall> {
    if !is_uuid(&run_id) {
        return None;
    }
    let body = serde_json::json!({ "token": token });
    Some(CcCompApiCall {
        method: "PUT".to_string(),
        path: format!("/api/v1/companion/live-activities/{run_id}/token"),
        body_json: body.to_string(),
    })
}

#[uniffi::export]
pub fn cc_comp_live_activity_clear_activity_token_request(run_id: String) -> Option<CcCompApiCall> {
    if !is_uuid(&run_id) {
        return None;
    }
    Some(CcCompApiCall {
        method: "DELETE".to_string(),
        path: format!("/api/v1/companion/live-activities/{run_id}/token"),
        body_json: "{}".to_string(),
    })
}

#[uniffi::export]
pub fn cc_comp_live_activity_attributes(
    run: CcCompRunSnapshot,
    now_epoch_secs: f64,
) -> CcCompLiveActivityAttributes {
    let started_epoch = parse_rfc3339_epoch_secs(&run.started_at).unwrap_or(now_epoch_secs) as i64;
    let raw_title = cc_comp_activity_run_title(run.work_title, run.purpose.clone());
    CcCompLiveActivityAttributes {
        run_id: run.id,
        title: clip_chars(&raw_title, 90),
        harness: run.harness,
        agent_name: clip_chars(&run.agent_name, 40),
        purpose: run.purpose,
        chat_id: run.chat_id,
        started_at_epoch: started_epoch,
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_content_state(
    run: CcCompRunSnapshot,
    now_epoch_secs: f64,
) -> CcCompLiveActivityState {
    let steps_total = run.plan.len() as i64;
    let steps_done = run.plan.iter().filter(|s| s.state == "done").count() as i64;
    let current_step = run
        .plan
        .iter()
        .find(|s| s.state == "current")
        .map(|s| s.text.as_str())
        .unwrap_or("");
    let status_label = match run.state.as_str() {
        "running" => "Working".to_string(),
        "starting" => "Starting".to_string(),
        _ => cc_comp_activity_state_label(run.state.clone(), run.wait_reason.clone()),
    };
    let needs_attention = cc_comp_activity_needs_attention(run.state.clone(), run.wait_reason);
    CcCompLiveActivityState {
        state: run.state,
        status_label,
        current_step: clip_chars(current_step, 90),
        tool_calls: run.tool_calls,
        steps_done,
        steps_total,
        needs_attention,
        updated_at_epoch: now_epoch_secs as i64,
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_visibly_equal(
    a: CcCompLiveActivityState,
    b: CcCompLiveActivityState,
) -> bool {
    a.state == b.state
        && a.status_label == b.status_label
        && a.current_step == b.current_step
        && a.tool_calls == b.tool_calls
        && a.steps_done == b.steps_done
        && a.steps_total == b.steps_total
        && a.needs_attention == b.needs_attention
}

#[uniffi::export]
pub fn cc_comp_live_activity_compact_trailing_badge(
    state: CcCompLiveActivityState,
) -> Option<String> {
    if state.needs_attention {
        return Some("Needs You".to_string());
    }
    match state.state.as_str() {
        "completed" => return Some("Done".to_string()),
        "failed" => return Some("Failed".to_string()),
        "cancelled" => return Some("Stopped".to_string()),
        _ => {}
    }
    if state.steps_total > 0 {
        return Some(format!("{}/{}", state.steps_done, state.steps_total));
    }
    None
}

#[uniffi::export]
pub fn cc_comp_live_activity_status_symbol(
    state: CcCompLiveActivityState,
    harness: String,
) -> String {
    if state.needs_attention {
        return "exclamationmark.circle.fill".to_string();
    }
    match state.state.as_str() {
        "completed" => "checkmark.circle.fill".to_string(),
        "failed" => "xmark.circle.fill".to_string(),
        "cancelled" => "stop.circle.fill".to_string(),
        "paused" => "pause.circle.fill".to_string(),
        "waiting_for_quota" => "hourglass".to_string(),
        _ => cc_comp_activity_harness_symbol(harness),
    }
}

#[uniffi::export]
pub fn cc_comp_live_activity_deep_link(run_id: String, chat_id: Option<String>) -> String {
    if let Some(cid) = chat_id
        && is_uuid(&cid)
    {
        return format!("vesper://chat/{cid}");
    }
    if is_uuid(&run_id) {
        return format!("vesper://run/{run_id}");
    }
    "vesper://mission".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_run(
        id: &str,
        purpose: &str,
        state: &str,
        started_at: &str,
        tool_calls: i64,
    ) -> CcCompRunSnapshot {
        CcCompRunSnapshot {
            id: id.to_string(),
            state: state.to_string(),
            purpose: purpose.to_string(),
            wait_reason: None,
            work_title: Some("Ship Live Activities".to_string()),
            harness: "claude-code".to_string(),
            agent_name: "Judy".to_string(),
            chat_id: None,
            started_at: started_at.to_string(),
            tool_calls,
            plan: vec![],
        }
    }

    #[test]
    fn token_requests_validate_uuids() {
        let start = cc_comp_live_activity_register_start_token_request(
            "aabbcc".to_string(),
            "sandbox".to_string(),
        );
        assert_eq!(start.method, "PUT");
        assert_eq!(start.path, "/api/v1/companion/live-activity-start-token");
        let parsed: serde_json::Value = serde_json::from_str(&start.body_json).unwrap();
        assert_eq!(parsed["token"], "aabbcc");
        assert_eq!(parsed["environment"], "sandbox");

        let clear = cc_comp_live_activity_clear_start_token_request();
        assert_eq!(clear.method, "DELETE");

        let run_id = "11111111-1111-1111-1111-111111111111".to_string();
        let reg =
            cc_comp_live_activity_register_activity_token_request(run_id.clone(), "dd".to_string())
                .unwrap();
        assert_eq!(reg.method, "PUT");
        assert_eq!(
            reg.path,
            format!("/api/v1/companion/live-activities/{run_id}/token")
        );
        assert!(
            cc_comp_live_activity_register_activity_token_request(
                "not-a-uuid".to_string(),
                "dd".to_string()
            )
            .is_none()
        );
        assert!(
            cc_comp_live_activity_clear_activity_token_request("not-a-uuid".to_string()).is_none()
        );
        assert_eq!(
            cc_comp_live_activity_clear_activity_token_request(run_id)
                .unwrap()
                .method,
            "DELETE"
        );
    }

    #[test]
    fn deep_links_prefer_chat_then_run_then_mission() {
        let run_id = "11111111-1111-1111-1111-111111111111".to_string();
        let chat_id = "22222222-2222-2222-2222-222222222222".to_string();
        assert_eq!(
            cc_comp_live_activity_deep_link(run_id.clone(), Some(chat_id.clone())),
            format!("vesper://chat/{chat_id}")
        );
        assert_eq!(
            cc_comp_live_activity_deep_link(run_id.clone(), None),
            format!("vesper://run/{run_id}")
        );
        assert_eq!(
            cc_comp_live_activity_deep_link("bad".to_string(), None),
            "vesper://mission"
        );
    }

    #[test]
    fn local_tracking_and_badges() {
        let now = parse_rfc3339_epoch_secs("2025-10-09T08:53:30Z").unwrap();
        let recent = "2025-10-09T08:53:29Z";
        let older = "2025-10-09T08:53:22Z";

        assert!(!cc_comp_live_activity_should_track_locally(
            make_run("r1", "chat", "running", recent, 0),
            now
        ));
        assert!(cc_comp_live_activity_should_track_locally(
            make_run("r2", "chat", "running", recent, 1),
            now
        ));
        assert!(cc_comp_live_activity_should_track_locally(
            make_run("r3", "chat", "running", older, 0),
            now
        ));
        assert!(cc_comp_live_activity_should_track_locally(
            make_run("r4", "ticket", "running", recent, 0),
            now
        ));
        assert!(!cc_comp_live_activity_should_track_locally(
            make_run("r5", "ticket", "completed", older, 5),
            now
        ));

        let active = CcCompLiveActivityState {
            state: "running".to_string(),
            status_label: "Working".to_string(),
            current_step: String::new(),
            tool_calls: 0,
            steps_done: 2,
            steps_total: 4,
            needs_attention: false,
            updated_at_epoch: 0,
        };
        assert_eq!(
            cc_comp_live_activity_compact_trailing_badge(active),
            Some("2/4".to_string())
        );

        let attention = CcCompLiveActivityState {
            state: "waiting".to_string(),
            status_label: "Waiting for approval".to_string(),
            current_step: String::new(),
            tool_calls: 0,
            steps_done: 0,
            steps_total: 0,
            needs_attention: true,
            updated_at_epoch: 0,
        };
        assert_eq!(
            cc_comp_live_activity_compact_trailing_badge(attention.clone()),
            Some("Needs You".to_string())
        );
        assert_eq!(
            cc_comp_live_activity_status_symbol(attention, "claude-code".to_string()),
            "exclamationmark.circle.fill"
        );
    }

    #[test]
    fn reconcile_deduplicates_and_ends_finished_before_starting_new() {
        let now = parse_rfc3339_epoch_secs("2025-10-09T08:53:30Z").unwrap();
        let started = "2025-10-09T08:53:20Z";

        let live_runs = vec![
            make_run("run-live-1", "ticket", "running", started, 2),
            make_run("run-live-2", "ticket", "running", started, 2),
            make_run("run-new", "ticket", "running", started, 1),
        ];
        let existing = vec![
            CcCompExistingActivitySnapshot {
                activity_id: "act-1-old".to_string(),
                run_id: "run-live-1".to_string(),
                is_terminal: false,
                updated_at_epoch: 100,
            },
            CcCompExistingActivitySnapshot {
                activity_id: "act-1-new".to_string(),
                run_id: "run-live-1".to_string(),
                is_terminal: false,
                updated_at_epoch: 200,
            },
            CcCompExistingActivitySnapshot {
                activity_id: "act-2".to_string(),
                run_id: "run-live-2".to_string(),
                is_terminal: false,
                updated_at_epoch: 150,
            },
            CcCompExistingActivitySnapshot {
                activity_id: "act-fin-a".to_string(),
                run_id: "run-finished".to_string(),
                is_terminal: false,
                updated_at_epoch: 90,
            },
            CcCompExistingActivitySnapshot {
                activity_id: "act-fin-b".to_string(),
                run_id: "run-finished".to_string(),
                is_terminal: false,
                updated_at_epoch: 95,
            },
        ];

        let plan = cc_comp_live_activity_plan_reconcile(existing, live_runs, now, 3);
        let fin_ids: Vec<&str> = plan
            .finished_activities_to_end
            .iter()
            .map(|a| a.activity_id.as_str())
            .collect();
        let dup_ids: Vec<&str> = plan
            .duplicate_activities_to_end
            .iter()
            .map(|a| a.activity_id.as_str())
            .collect();
        assert_eq!(fin_ids, vec!["act-fin-a", "act-fin-b"]);
        assert_eq!(dup_ids, vec!["act-1-old"]);
        assert_eq!(plan.remaining_live_count, 2);
        assert_eq!(plan.run_ids_to_start, vec!["run-new".to_string()]);
    }
}
