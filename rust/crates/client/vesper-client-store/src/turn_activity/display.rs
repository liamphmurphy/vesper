//! Display helpers on the folded turn records (worker lanes, plan progress, PR gate checks),
//! exported as methods so the native views read them straight off the Rust records.

use super::fold::{
    TaPlanProgress, TaPrGateCheck, TaPrGateCheckStatus, TaPrGateSubcommand, TaSubagentLane,
    compact_subcommand_breakdown,
};
use super::timing::{
    DEFAULT_AMBER_SECONDS, DEFAULT_RED_SECONDS, TaGateLiveness, evaluate_liveness,
};

#[uniffi::export]
impl TaSubagentLane {
    pub fn has_diff_stats(&self) -> bool {
        self.files_changed > 0 || self.lines_added > 0 || self.lines_removed > 0
    }

    pub fn has_merge_conflict(&self) -> bool {
        self.merge_status.as_deref() == Some("conflict") || !self.conflict_files.is_empty()
    }

    /// The lane's role when the persona named one, else its capitalized agent type.
    pub fn display_name(&self) -> String {
        if let Some(role) = self
            .role
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            return role.to_string();
        }
        let mut chars = self.agent_type.trim().chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => "Worker".to_string(),
        }
    }
}

#[uniffi::export]
impl TaPlanProgress {
    /// "3/5 steps", with "· 1 failed" when any step failed.
    pub fn progress_label(&self) -> String {
        let noun = if self.total == 1 { "step" } else { "steps" };
        let base = format!("{}/{} {noun}", self.completed, self.total);
        if self.failed > 0 {
            format!("{base} · {} failed", self.failed)
        } else {
            base
        }
    }
}

#[uniffi::export]
impl TaPrGateCheckStatus {
    /// The wire value (`pending`, `running`, `passed`, `failed`, `skipped`).
    pub fn raw_value(&self) -> String {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
        .to_string()
    }
}

/// `error` means the check couldn't run (an environment fault), not that the code failed it.
fn outcome_is(outcome: Option<&str>, expected: &str) -> bool {
    outcome.is_some_and(|o| o.eq_ignore_ascii_case(expected))
}

#[uniffi::export]
impl TaPrGateSubcommand {
    pub fn is_environment_error(&self) -> bool {
        outcome_is(self.outcome.as_deref(), "error")
    }

    pub fn is_deferred_to_ci(&self) -> bool {
        outcome_is(self.outcome.as_deref(), "deferred")
    }
}

#[uniffi::export]
impl TaPrGateCheck {
    pub fn is_environment_error(&self) -> bool {
        outcome_is(self.outcome.as_deref(), "error")
    }

    pub fn is_deferred_to_ci(&self) -> bool {
        outcome_is(self.outcome.as_deref(), "deferred")
    }

    /// Structural fingerprint excluding streamed `tail_lines`, `last_output_at`, and ticking
    /// `duration_ms` so view `.animation(..., value:)` transitions only fire when rows actually
    /// start, finish, retry, or change outcome.
    pub fn structural_animation_token(&self) -> String {
        let subs = self
            .subcommands
            .iter()
            .map(|s| {
                format!(
                    "{}:{}:{}",
                    s.id,
                    s.status.raw_value(),
                    s.outcome.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{}:{}:{}:{}:{}:[{subs}]",
            self.id,
            self.status.raw_value(),
            self.outcome.as_deref().unwrap_or(""),
            self.reused,
            self.retried
        )
    }

    /// Heartbeat of a running check from its last output (or start); `None` once it settles.
    pub fn liveness(&self, now_epoch: f64) -> Option<TaGateLiveness> {
        if self.status != TaPrGateCheckStatus::Running {
            return None;
        }
        evaluate_liveness(
            self.last_output_at.or(self.started_at),
            now_epoch,
            DEFAULT_AMBER_SECONDS,
            DEFAULT_RED_SECONDS,
        )
    }

    /// The running check's elapsed time (never below its reported duration), else its duration.
    pub fn live_duration_ms(&self, now_epoch: f64) -> Option<i64> {
        if self.status == TaPrGateCheckStatus::Running
            && let Some(started_at) = self.started_at.filter(|s| *s > 0.0)
        {
            let elapsed = (((now_epoch - started_at) * 1000.0).round() as i64).max(0);
            return Some(self.duration_ms.unwrap_or(0).max(elapsed));
        }
        self.duration_ms
    }

    /// Compact inline sub-command timing breakdown (e.g. `Rust server build 8s · macOS Swift build 48s`).
    pub fn compact_subcommand_breakdown(&self) -> Option<String> {
        compact_subcommand_breakdown(&self.subcommands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_activity::fold::{TaPrGateLiveState, TaSubagentState};

    fn lane(agent_type: &str, role: Option<&str>) -> TaSubagentLane {
        TaSubagentLane {
            id: "w1".into(),
            agent_type: agent_type.into(),
            role: role.map(Into::into),
            tier: None,
            model: None,
            state: TaSubagentState::Running,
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
            conflict_files: vec![],
        }
    }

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
            tail_lines: vec![],
            tail_total_lines: 0,
            reused: false,
            subcommands: vec![],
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
            stage: None,
            head_sha: None,
            verdict: None,
            error_count: 1,
            deferred_count: 0,
        }
    }

    #[test]
    fn lane_display_name_prefers_role_then_capitalized_type() {
        assert_eq!(
            lane("explorer", Some("  Reviewer ")).display_name(),
            "Reviewer"
        );
        assert_eq!(lane(" explorer ", Some("  ")).display_name(), "Explorer");
        assert_eq!(lane("  ", None).display_name(), "Worker");
    }

    #[test]
    fn lane_diff_and_conflict_flags() {
        let mut l = lane("helper", None);
        assert!(!l.has_diff_stats());
        assert!(!l.has_merge_conflict());
        l.lines_removed = 3;
        l.merge_status = Some("conflict".into());
        assert!(l.has_diff_stats());
        assert!(l.has_merge_conflict());
        l.merge_status = None;
        l.conflict_files = vec!["a.rs".into()];
        assert!(l.has_merge_conflict());
    }

    #[test]
    fn plan_progress_label_counts_failures() {
        let mut p = TaPlanProgress {
            steps: vec![],
            completed: 1,
            failed: 0,
            total: 1,
            active_step: None,
        };
        assert_eq!(p.progress_label(), "1/1 step");
        p.total = 4;
        p.failed = 2;
        assert_eq!(p.progress_label(), "1/4 steps · 2 failed");
    }

    #[test]
    fn check_outcomes_and_token() {
        let mut c = check("lint", 2, TaPrGateCheckStatus::Failed);
        c.outcome = Some("Error".into());
        assert!(c.is_environment_error());
        assert!(!c.is_deferred_to_ci());
        c.subcommands = vec![TaPrGateSubcommand {
            id: "0:clippy".into(),
            name: "clippy".into(),
            command: None,
            status: TaPrGateCheckStatus::Passed,
            duration_ms: None,
            progress_label: None,
            progress_done: None,
            progress_total: None,
            active_detail: None,
            outcome: Some("DEFERRED".into()),
            cause_code: None,
            retried: false,
        }];
        assert!(c.subcommands[0].is_deferred_to_ci());
        assert_eq!(
            c.structural_animation_token(),
            "lint:failed:Error:false:false:[0:clippy:passed:DEFERRED]"
        );
    }

    #[test]
    fn check_liveness_and_live_duration_only_while_running() {
        let mut c = check("tests", 2, TaPrGateCheckStatus::Running);
        c.started_at = Some(1_000.0);
        c.duration_ms = Some(500);
        assert_eq!(c.live_duration_ms(1_002.0), Some(2_000));
        assert_eq!(
            c.liveness(1_100.0),
            Some(TaGateLiveness::QuietAmber { seconds_ago: 100 })
        );
        c.status = TaPrGateCheckStatus::Passed;
        assert_eq!(c.live_duration_ms(1_002.0), Some(500));
        assert_eq!(c.liveness(1_100.0), None);
    }

    #[test]
    fn live_state_counts_and_freshest_liveness() {
        let mut quiet = check("lint", 2, TaPrGateCheckStatus::Running);
        quiet.started_at = Some(1_000.0);
        let mut streaming = check("tests", 2, TaPrGateCheckStatus::Running);
        streaming.last_output_at = Some(1_395.0);
        let mut reused = check("build", 2, TaPrGateCheckStatus::Passed);
        reused.reused = true;
        let s = state(vec![quiet, streaming, reused]);
        assert_eq!(s.completed_count(), 5);
        assert_eq!(s.reused_count(), 1);
        assert!(s.all_tier2_reused());
        assert_eq!(s.running_checks().len(), 2);
        assert_eq!(s.active_check().map(|c| c.id), Some("lint".to_string()));
        assert_eq!(
            s.active_liveness(1_400.0),
            Some(TaGateLiveness::Active { seconds_ago: 5 })
        );
        assert_eq!(
            state(vec![]).active_liveness(1_400.0),
            Some(TaGateLiveness::StuckRed { seconds_ago: 400 })
        );
        assert!(!state(vec![]).all_tier2_reused());
        let red = TaGateLiveness::StuckRed { seconds_ago: 400 };
        assert!(red.is_quiet() && red.is_stuck());
        assert!(!TaGateLiveness::Active { seconds_ago: 1 }.is_quiet());
        assert!(!TaGateLiveness::QuietAmber { seconds_ago: 99 }.is_stuck());
        assert_eq!(red.badge_label(), "Quiet 6m 40s · may be stuck");
        assert_eq!(
            state(vec![check("lint", 1, TaPrGateCheckStatus::Pending)])
                .structural_animation_token(),
            "progress:running::lint:pending::false:false:[]"
        );
    }
}
