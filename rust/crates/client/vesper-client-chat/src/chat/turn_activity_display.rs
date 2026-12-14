//! Display values the working card derives from folded turn activity records
//! (`vesper_client_store::turn_activity`): subagent lane names, PR gate check and live-state
//! summaries, liveness and animation fingerprints. VesperCore exposes the `Ta*` records directly
//! (`ChatTurnActivity.swift`) and reads these instead of recomputing them in Swift.

use vesper_client_store::turn_activity::timing::{
    DEFAULT_AMBER_SECONDS, DEFAULT_RED_SECONDS, evaluate_liveness,
};
use vesper_client_store::turn_activity::{
    TaGateLiveness, TaPrGateCheck, TaPrGateCheckStatus, TaPrGateLiveState, TaPrGateSubcommand,
    TaSubagentLane,
};

/// How a subagent lane is labelled: its role, else its agent type capitalized, else "Worker".
#[uniffi::export]
pub fn cc_chat_subagent_display_name(lane: TaSubagentLane) -> String {
    subagent_display_name(lane.role.as_deref(), &lane.agent_type)
}

pub fn subagent_display_name(role: Option<&str>, agent_type: &str) -> String {
    if let Some(role) = role.map(str::trim).filter(|r| !r.is_empty()) {
        return role.to_string();
    }
    let cleaned = agent_type.trim();
    let mut chars = cleaned.chars();
    match chars.next() {
        None => "Worker".to_string(),
        Some(first) => first.to_uppercase().chain(chars).collect(),
    }
}

fn outcome_is(outcome: Option<&str>, expected: &str) -> bool {
    outcome.is_some_and(|o| o.eq_ignore_ascii_case(expected))
}

/// Whether a gate check or sub-command ended in an environment error (`outcome == "error"`).
#[uniffi::export]
pub fn cc_chat_pr_gate_outcome_is_error(outcome: Option<String>) -> bool {
    outcome_is(outcome.as_deref(), "error")
}

/// Whether a gate check or sub-command was deferred to CI (`outcome == "deferred"`).
#[uniffi::export]
pub fn cc_chat_pr_gate_outcome_is_deferred(outcome: Option<String>) -> bool {
    outcome_is(outcome.as_deref(), "deferred")
}

fn status_raw(status: TaPrGateCheckStatus) -> &'static str {
    match status {
        TaPrGateCheckStatus::Pending => "pending",
        TaPrGateCheckStatus::Running => "running",
        TaPrGateCheckStatus::Passed => "passed",
        TaPrGateCheckStatus::Failed => "failed",
        TaPrGateCheckStatus::Skipped => "skipped",
    }
}

fn subcommand_token(sub: &TaPrGateSubcommand) -> String {
    format!(
        "{}:{}:{}",
        sub.id,
        status_raw(sub.status),
        sub.outcome.as_deref().unwrap_or("")
    )
}

/// Structural fingerprint of a check, excluding streamed tail lines, `last_output_at` and the
/// ticking duration, so animations fire only when rows start, finish, retry or change outcome.
pub fn check_structural_token(check: &TaPrGateCheck) -> String {
    let subs = check
        .subcommands
        .iter()
        .map(subcommand_token)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}:{}:{}:{}:{}:[{}]",
        check.id,
        status_raw(check.status),
        check.outcome.as_deref().unwrap_or(""),
        check.reused,
        check.retried,
        subs
    )
}

/// What a gate check row shows that depends on the clock.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatPrGateCheckLive {
    /// Heartbeat state while the check runs, nil otherwise.
    pub liveness: Option<TaGateLiveness>,
    /// The reported duration, or the time since it started while it runs.
    pub duration_ms: Option<i64>,
}

pub fn check_liveness(check: &TaPrGateCheck, now_epoch: f64) -> Option<TaGateLiveness> {
    if check.status != TaPrGateCheckStatus::Running {
        return None;
    }
    evaluate_liveness(
        check.last_output_at.or(check.started_at),
        now_epoch,
        DEFAULT_AMBER_SECONDS,
        DEFAULT_RED_SECONDS,
    )
}

pub fn check_live_duration_ms(check: &TaPrGateCheck, now_epoch: f64) -> Option<i64> {
    match check.started_at {
        Some(started) if check.status == TaPrGateCheckStatus::Running && started > 0.0 => {
            let elapsed = (((now_epoch - started) * 1000.0).round() as i64).max(0);
            Some(check.duration_ms.unwrap_or(0).max(elapsed))
        }
        _ => check.duration_ms,
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_check_live(check: TaPrGateCheck, now_epoch: f64) -> CcChatPrGateCheckLive {
    CcChatPrGateCheckLive {
        liveness: check_liveness(&check, now_epoch),
        duration_ms: check_live_duration_ms(&check, now_epoch),
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_check_structural_token(check: TaPrGateCheck) -> String {
    check_structural_token(&check)
}

/// Values the PR gate cards derive from a live gate run.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrGateLiveSummary {
    /// Staging progress belongs to the push card, not the run card.
    pub is_staging: bool,
    pub is_running: bool,
    /// Passed, failed, errored and skipped checks.
    pub completed_count: i64,
    pub reused_count: i64,
    /// Every passed tier-2 check was reused from an earlier run (and there was at least one).
    pub all_tier2_reused: bool,
    /// Indexes into `checks` of the running ones, in order.
    pub running_indexes: Vec<i64>,
    /// Structural fingerprint for animations (see `check_structural_token`).
    pub structural_animation_token: String,
}

pub fn live_summary(state: &TaPrGateLiveState) -> CcChatPrGateLiveSummary {
    let tier2_passed: Vec<&TaPrGateCheck> = state
        .checks
        .iter()
        .filter(|c| c.tier == 2 && c.status == TaPrGateCheckStatus::Passed)
        .collect();
    let tokens = state
        .checks
        .iter()
        .map(check_structural_token)
        .collect::<Vec<_>>()
        .join("|");
    CcChatPrGateLiveSummary {
        is_staging: state.is_staging(),
        is_running: state.is_running(),
        completed_count: state.passed_count
            + state.failed_count
            + state.error_count
            + state.skipped_count,
        reused_count: state.checks.iter().filter(|c| c.reused).count() as i64,
        all_tier2_reused: !tier2_passed.is_empty() && tier2_passed.iter().all(|c| c.reused),
        running_indexes: state
            .checks
            .iter()
            .enumerate()
            .filter(|(_, c)| c.status == TaPrGateCheckStatus::Running)
            .map(|(i, _)| i as i64)
            .collect(),
        structural_animation_token: format!(
            "{}:{}:{}:{}",
            state.phase,
            state.status,
            state.verdict.as_deref().unwrap_or(""),
            tokens
        ),
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_live_summary(state: TaPrGateLiveState) -> CcChatPrGateLiveSummary {
    live_summary(&state)
}

/// Liveness across all concurrently running checks: the freshest one, so a quiet parallel lane
/// doesn't flag the whole run as quiet or stuck while another streams; else the run's update time.
#[uniffi::export]
pub fn cc_chat_pr_gate_active_liveness(
    state: TaPrGateLiveState,
    now_epoch: f64,
) -> Option<TaGateLiveness> {
    state.active_liveness(now_epoch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(id: &str, tier: i64, status: TaPrGateCheckStatus) -> TaPrGateCheck {
        TaPrGateCheck {
            id: id.into(),
            name: id.into(),
            tier,
            category: "verification".into(),
            status,
            summary: None,
            detail: None,
            command: None,
            source: None,
            duration_ms: None,
            blocking: true,
            started_at: None,
            last_output_at: None,
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            tail_lines: Vec::new(),
            tail_total_lines: 0,
            reused: false,
            subcommands: Vec::new(),
            outcome: None,
            cause_code: None,
            retried: false,
        }
    }

    fn state(checks: Vec<TaPrGateCheck>) -> TaPrGateLiveState {
        TaPrGateLiveState {
            phase: "progress".into(),
            status: "running".into(),
            preset: None,
            persona_name: None,
            repository: None,
            branch: None,
            config_source: None,
            config_modified: false,
            draft_pr_url: None,
            draft_pr_number: None,
            remediation_attempt: None,
            max_remediation_attempts: None,
            duration_ms: None,
            passed_count: 2,
            failed_count: 1,
            skipped_count: 1,
            running_count: 0,
            total_count: 5,
            checks,
            updated_at: 1_000.0,
            stage: Some("staging".into()),
            head_sha: None,
            verdict: None,
            error_count: 1,
            deferred_count: 0,
        }
    }

    fn lane(role: Option<&str>, agent_type: &str) -> TaSubagentLane {
        TaSubagentLane {
            id: "a".into(),
            agent_type: agent_type.into(),
            role: role.map(Into::into),
            tier: None,
            model: None,
            state: vesper_client_store::turn_activity::TaSubagentState::Queued,
            current_status: None,
            current_target: None,
            tool_call_count: 0,
            started_at: None,
            ended_at: None,
            duration_ms: None,
            error: None,
            isolated: false,
            merge_status: None,
            files_changed: 0,
            lines_added: 0,
            lines_removed: 0,
            conflict_files: Vec::new(),
        }
    }

    #[test]
    fn subagent_display_name_prefers_role_then_capitalized_type() {
        assert_eq!(
            cc_chat_subagent_display_name(lane(Some("  Reviewer "), "helper")),
            "Reviewer"
        );
        assert_eq!(
            cc_chat_subagent_display_name(lane(Some("  "), " explorer ")),
            "Explorer"
        );
        assert_eq!(cc_chat_subagent_display_name(lane(None, "   ")), "Worker");
    }

    #[test]
    fn outcomes_compare_case_insensitively() {
        assert!(cc_chat_pr_gate_outcome_is_error(Some("ERROR".into())));
        assert!(!cc_chat_pr_gate_outcome_is_error(None));
        assert!(cc_chat_pr_gate_outcome_is_deferred(Some("Deferred".into())));
        assert!(!cc_chat_pr_gate_outcome_is_deferred(Some("error".into())));
    }

    #[test]
    fn check_live_values_follow_the_clock_only_while_running() {
        let mut c = check("lint", 2, TaPrGateCheckStatus::Running);
        c.started_at = Some(100.0);
        c.duration_ms = Some(500);
        let live = cc_chat_pr_gate_check_live(c.clone(), 102.0);
        assert_eq!(live.duration_ms, Some(2000));
        assert_eq!(
            live.liveness,
            Some(TaGateLiveness::Active { seconds_ago: 2 })
        );
        c.last_output_at = Some(1.0);
        assert_eq!(
            cc_chat_pr_gate_check_live(c.clone(), 400.0).liveness,
            Some(TaGateLiveness::StuckRed { seconds_ago: 399 })
        );
        c.status = TaPrGateCheckStatus::Passed;
        let done = cc_chat_pr_gate_check_live(c, 102.0);
        assert_eq!(done.duration_ms, Some(500));
        assert_eq!(done.liveness, None);
    }

    #[test]
    fn live_summary_counts_and_fingerprints() {
        let mut a = check("a", 2, TaPrGateCheckStatus::Passed);
        a.reused = true;
        let mut b = check("b", 2, TaPrGateCheckStatus::Running);
        b.subcommands = vec![TaPrGateSubcommand {
            id: "0:x".into(),
            name: "x".into(),
            command: None,
            status: TaPrGateCheckStatus::Passed,
            duration_ms: None,
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            outcome: Some("deferred".into()),
            cause_code: None,
            retried: false,
        }];
        let s = live_summary(&state(vec![a, b]));
        assert!(s.is_staging);
        assert!(s.is_running);
        assert_eq!(s.completed_count, 5);
        assert_eq!(s.reused_count, 1);
        assert!(s.all_tier2_reused);
        assert_eq!(s.running_indexes, vec![1]);
        assert_eq!(
            s.structural_animation_token,
            "progress:running::a:passed::true:false:[]|b:running::false:false:[0:x:passed:deferred]"
        );
    }

    #[test]
    fn active_liveness_falls_back_to_updated_at() {
        let s = state(vec![check("a", 1, TaPrGateCheckStatus::Passed)]);
        assert_eq!(
            cc_chat_pr_gate_active_liveness(s, 1_100.0),
            Some(TaGateLiveness::QuietAmber { seconds_ago: 100 })
        );
    }
}
