//! Skipping the gates at the person's request: a port of
//! `server/internal/prgates/skip.go`.

use super::eval::{GateResult, Report, STATUS_SKIPPED};
use super::{GATE_NO_SECRETS_AND_PATTERNS, gate_descriptor};
use crate::personas::prgates_policy::Policy;

/// Bounds the quoted request recorded with skipped gates.
pub const MAX_SKIP_REASON_LENGTH: usize = 500;

/// Labels each gate the person asked to skip.
pub const SKIPPED_GATE_SUMMARY: &str = "Skipped at the person's request";

/// The policy to run when the person asked to skip the PR quality gates for
/// one push, and the IDs of the enabled gates it skips. Only the secrets and
/// forbidden-pattern scan still runs: it takes milliseconds, and a
/// credential pushed to GitHub can't be taken back. Enforcement settings are
/// kept so a failed scan still blocks the push.
pub fn with_gates_skipped(p: &Policy) -> (Policy, Vec<String>) {
    let skipped = p
        .enabled_gate_ids()
        .into_iter()
        .filter(|id| *id != GATE_NO_SECRETS_AND_PATTERNS)
        .map(str::to_string)
        .collect();
    let mut run = p.clone();
    run.pr_contract = false;
    run.clean_worktree = false;
    run.diff_budget = false;
    run.test_paired = false;
    run.build = false;
    run.lint = false;
    run.tests = false;
    run.codegen_sync = false;
    run.no_unwired_exports = false;
    (run, skipped)
}

impl Report {
    /// Records that the person asked to skip the gates in `ids`, quoting
    /// `reason`, and adds a skipped check for each.
    pub fn mark_gates_skipped(&mut self, reason: &str, ids: &[String]) {
        self.gates_skipped = true;
        self.skip_reason = clip_skip_reason(reason);
        for id in ids {
            let d = gate_descriptor(id);
            self.set_check(GateResult {
                id: id.clone(),
                name: d.map(|d| d.name.to_string()).unwrap_or_default(),
                tier: d.map(|d| d.tier).unwrap_or_default(),
                category: d.map(|d| d.category.to_string()).unwrap_or_default(),
                status: STATUS_SKIPPED.into(),
                summary: SKIPPED_GATE_SUMMARY.into(),
                ..GateResult::default()
            });
        }
    }
}

/// Trims `reason` and bounds it to [`MAX_SKIP_REASON_LENGTH`] characters.
pub fn clip_skip_reason(reason: &str) -> String {
    reason.trim().chars().take(MAX_SKIP_REASON_LENGTH).collect()
}
