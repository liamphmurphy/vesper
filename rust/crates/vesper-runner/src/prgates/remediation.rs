//! Failed-gate remediation prompts: a port of
//! `server/internal/prgates/remediation.go`.

use std::fmt::Write as _;

use vesper_core::error::AppError;

use super::config::GATE_STORAGE_POLICY;
use super::eval::{OUTCOME_ERROR, Report, STATUS_FAILED, VERDICT_INCONCLUSIVE, clip_tail};

const REMEDIATION_DETAIL_MAX_BYTES: usize = 2000;

/// One push request whose PR quality gates failed.
#[derive(Clone, Debug, Default)]
pub struct RemediationTarget {
    pub repository: String,
    pub branch: String,
    pub title: String,
    pub draft: bool,
    pub report: Report,
}

/// Whether a failed gate report is eligible for bounded automatic
/// remediation. Modifying `.vesper/gates.yaml`, hitting an infrastructure
/// `OUTCOME_ERROR` (`VERDICT_INCONCLUSIVE`), or violating the repository's
/// gate storage policy never wakes up an automatic remediation turn.
pub fn can_auto_remediate(rep: &Report) -> bool {
    if rep.status != STATUS_FAILED
        || rep.verdict == VERDICT_INCONCLUSIVE
        || rep.failed_count == 0
        || rep.error_count > 0
        || rep.config_modified
    {
        return false;
    }
    let mut has_failed = false;
    for ch in &rep.checks {
        if ch.outcome == OUTCOME_ERROR {
            return false;
        }
        if ch.status != STATUS_FAILED {
            continue;
        }
        if ch.id == GATE_STORAGE_POLICY {
            return false;
        }
        has_failed = true;
    }
    has_failed
}

/// A focused follow-up prompt telling the coding persona to fix failed PR
/// quality gates on the target branches, re-run run_pr_gates and call
/// request_push again.
pub fn format_remediation_prompt(
    targets: &[RemediationTarget],
    attempt: i64,
    max_attempts: i64,
    automatic: bool,
) -> Result<String, AppError> {
    let failed: Vec<&RemediationTarget> = targets
        .iter()
        .filter(|t| {
            t.report.status == STATUS_FAILED
                && t.report
                    .checks
                    .iter()
                    .any(|c| c.status == STATUS_FAILED && c.outcome != OUTCOME_ERROR)
        })
        .collect();
    let Some(t0) = failed.first() else {
        return Err(AppError::conflict(
            "no failed PR quality gates are recorded to remediate",
        ));
    };

    let mut b = String::new();
    if automatic {
        if attempt > 0 && max_attempts > 0 {
            let _ = write!(
                b,
                "(Vesper: this is an automatic PR gate remediation follow-up, attempt {attempt} of {max_attempts}, not a message from the person.)\n\n"
            );
        } else {
            b.push_str("(Vesper: this is an automatic PR gate remediation follow-up, not a message from the person.)\n\n");
        }
        b.push_str("PR quality gates failed while staging your push request. Fix every failing gate listed below and re-submit the push request.\n");
    } else if failed.len() == 1 && !t0.branch.trim().is_empty() {
        let _ = write!(
            b,
            "Fix the failed PR quality gates for branch `{}`",
            t0.branch.trim()
        );
        if !t0.repository.trim().is_empty() {
            let _ = write!(b, " in `{}`", t0.repository.trim());
        }
        b.push_str(".\n");
    } else {
        b.push_str("Fix the failed PR quality gates listed below.\n");
    }

    for (idx, t) in failed.iter().enumerate() {
        b.push('\n');
        let branch = match t.branch.trim() {
            "" => "(unknown branch)",
            s => s,
        };
        if failed.len() > 1 {
            let _ = write!(b, "## {}. Branch `{branch}`", idx + 1);
        } else {
            let _ = write!(b, "## Branch `{branch}`");
        }
        let repo = t.repository.trim();
        if !repo.is_empty() {
            let _ = write!(b, " ({repo})");
        }
        b.push('\n');
        let title = t.title.trim();
        if !title.is_empty() {
            let _ = writeln!(b, "PR title: {title}");
        }
        if t.report.config_modified {
            b.push_str("Warning: `.vesper/gates.yaml` was modified in this branch. Do not weaken or bypass repository gate rules; only edit it if the person explicitly asked.\n");
        }
        let mut n = 0;
        for ch in t
            .report
            .checks
            .iter()
            .filter(|c| c.status == STATUS_FAILED && c.outcome != OUTCOME_ERROR)
        {
            n += 1;
            let name = match ch.name.trim() {
                "" => ch.id.as_str(),
                s => s,
            };
            let _ = write!(b, "\n{n}. **{name}** (`{}`)\n", ch.id);
            let cmd = ch.command.trim();
            if !cmd.is_empty() {
                let _ = writeln!(b, "   - Command: `{cmd}`");
            }
            let sum = ch.summary.trim();
            if !sum.is_empty() {
                let _ = writeln!(b, "   - Summary: {sum}");
            }
            let detail = clip_tail(&ch.detail, REMEDIATION_DETAIL_MAX_BYTES);
            if !detail.is_empty() {
                b.push_str("   - Output:\n```text\n");
                b.push_str(&detail);
                b.push_str("\n```\n");
            }
        }
    }

    b.push_str("\n## Remediation steps\n");
    if failed.len() == 1 && !t0.branch.trim().is_empty() {
        let _ = writeln!(
            b,
            "1. Check out `{}` in the target repository checkout and fix the root cause of every failed gate above (never weaken or tamper with `.vesper/gates.yaml`).",
            t0.branch.trim()
        );
    } else {
        b.push_str("1. Check out each branch above in its repository checkout and fix the root cause of every failed gate (never weaken or tamper with `.vesper/gates.yaml`).\n");
    }
    b.push_str("2. Commit all changes cleanly so the working tree has no uncommitted edits or stray untracked files.\n");
    b.push_str("3. Run `run_pr_gates` (passing `branch`, `title`, and `body`) to verify all gates pass before requesting a push.\n");
    b.push_str("4. Once `run_pr_gates` passes, call `request_push` targeting the same branch so Vesper supersedes the blocked request and stages the updated commit.\n");
    b.push_str("5. If a gate failure genuinely requires human input or cannot be resolved safely, explain why clearly to the person instead of calling `request_push`.\n");
    Ok(b)
}
