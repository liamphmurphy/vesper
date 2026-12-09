//! Gate results, reports and the Tier 1 checks: a port of
//! `server/internal/prgates/eval.go` without `CheckUnwiredExports` (it reads
//! a code-graph index, which isn't ported; the runner reaches it through the
//! [`crate::engine::pr_gates::PrGateCodeGraph`] stand-in) and
//! `ValidateYAMLWithSamples` (an MCP tool's).

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use vesper_harness::gocompat::{go_quote, is_false, is_zero_i64, null_default};

use super::config::{
    CommandSpec, DEFAULT_IGNORE_GLOBS, DEFAULT_TEST_GLOBS, RepoConfig, compile_pattern,
    match_any_glob, merge_unique_strings,
};
use super::{
    GATE_DIFF_BUDGET, GATE_NO_SECRETS_AND_PATTERNS, GATE_PR_CONTRACT, GATE_TEST_PAIRED,
    gate_descriptor,
};
use crate::ingestguard::{self, Surface};
use crate::personas::prgates_policy::{
    DEFAULT_MAX_CHANGED_FILES, DEFAULT_MAX_CHANGED_LINES, DEFAULT_MAX_TITLE_LENGTH,
    DEFAULT_REQUIRED_SECTIONS, Policy,
};

/// Gate statuses shared by stored receipts, API responses and live events.
pub const STATUS_PENDING: &str = "pending";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_PASSED: &str = "passed";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_SKIPPED: &str = "skipped";

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// One sub-command inside a Tier 2 gate (Go `SubcommandResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubcommandResult {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub progress_label: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub progress_done: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub progress_total: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_detail: String,
}

/// The outcome of one check-listable gate (Go `GateResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tier: i64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default)]
    pub blocking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub progress_label: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub progress_done: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub progress_total: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_detail: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub tail_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub tail_total_lines: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reused: bool,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub subcommands: Vec<SubcommandResult>,
}

/// The live progress snapshot and final receipt of a PR quality gate
/// evaluation (Go `Report`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preset: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub config_source: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub config_modified: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft_pr_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub draft_pr_number: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default)]
    pub passed_count: i64,
    #[serde(default)]
    pub failed_count: i64,
    #[serde(default)]
    pub skipped_count: i64,
    #[serde(default)]
    pub running_count: i64,
    #[serde(default)]
    pub total_count: i64,
    #[serde(default)]
    pub block_auto_push: bool,
    #[serde(default)]
    pub require_override: bool,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub remediation_attempt: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub max_remediation_attempts: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub checks: Vec<GateResult>,

    /// Set when the person asked to skip the gates for this push;
    /// `skip_reason` quotes them. Such a report never auto-ships.
    #[serde(default, skip_serializing_if = "is_false")]
    pub gates_skipped: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skip_reason: String,

    /// The change touches `.github/workflows/`: such a push never auto-ships
    /// or backs up as a draft PR.
    #[serde(default, skip_serializing_if = "is_false")]
    pub workflows_modified: bool,

    /// The commit these gates verified.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_sha: String,
    /// The same turn's run_pr_gates pass on this branch, on staging reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_check: Option<SelfCheck>,
    /// Why staging re-ran slow gates the self-check had already passed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reuse_miss_reason: String,
}

/// An in-turn run_pr_gates pass for one branch (Go `SelfCheck`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfCheck {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head_sha: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub passed_count: i64,
    #[serde(default)]
    pub failed_count: i64,
    #[serde(default)]
    pub total_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "null_default")]
    pub checks: Vec<SelfCheckGate>,
}

/// One gate's outcome within a [`SelfCheck`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfCheckGate {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub tier: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
}

/// Condenses a finished run_pr_gates report.
pub fn summarize_self_check(r: &Report) -> SelfCheck {
    SelfCheck {
        head_sha: r.head_sha.clone(),
        status: r.status.clone(),
        passed_count: r.passed_count,
        failed_count: r.failed_count,
        total_count: r.total_count,
        duration_ms: r.duration_ms,
        finished_at: r.finished_at,
        checks: r
            .checks
            .iter()
            .map(|c| SelfCheckGate {
                id: c.id.clone(),
                tier: c.tier,
                status: c.status.clone(),
                duration_ms: c.duration_ms,
            })
            .collect(),
    }
}

impl SelfCheck {
    /// Whether any slow (Tier 2) gate passed, i.e. whether staging had
    /// anything to reuse.
    pub fn passed_tier2(&self) -> bool {
        self.checks
            .iter()
            .any(|g| g.tier == 2 && g.status == STATUS_PASSED)
    }

    /// The self-check outcome for gate `id`.
    pub fn gate(&self, id: &str) -> Option<&SelfCheckGate> {
        self.checks.iter().find(|g| g.id == id)
    }
}

/// The minimal language-agnostic view of one changed file in a diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    /// `added`, `modified`, `deleted` or `renamed`.
    pub status: String,
    pub additions: i64,
    pub deletions: i64,
    pub patch: String,
}

impl Report {
    /// An initial queued report listing all enabled gates in order so the UI
    /// shows the full checklist while staging starts (Go
    /// `NewPendingReport`).
    pub fn new_pending(p: &Policy, persona_name: &str, repo: &str, branch: &str) -> Report {
        let checks: Vec<GateResult> = p
            .enabled_gate_ids()
            .into_iter()
            .map(|id| {
                let d = gate_descriptor(id);
                GateResult {
                    id: id.to_string(),
                    name: d.map(|d| d.name.to_string()).unwrap_or_default(),
                    tier: d.map(|d| d.tier).unwrap_or_default(),
                    category: d.map(|d| d.category.to_string()).unwrap_or_default(),
                    status: STATUS_PENDING.into(),
                    blocking: true,
                    ..GateResult::default()
                }
            })
            .collect();
        Report {
            status: if checks.is_empty() {
                STATUS_SKIPPED
            } else {
                STATUS_RUNNING
            }
            .into(),
            preset: p.preset.clone(),
            persona_name: persona_name.to_string(),
            repository: repo.to_string(),
            branch: branch.to_string(),
            started_at: Some(Utc::now()),
            total_count: checks.len() as i64,
            block_auto_push: p.blocks_auto_push(),
            require_override: p.requires_override(),
            checks,
            ..Report::default()
        }
    }

    /// Refreshes the counters and overall status from the checks.
    pub fn recount(&mut self, finished: bool) {
        let (mut passed, mut failed, mut skipped, mut running, mut pending) = (0, 0, 0, 0, 0);
        for c in &self.checks {
            match c.status.as_str() {
                STATUS_PASSED => passed += 1,
                STATUS_FAILED => failed += 1,
                STATUS_SKIPPED => skipped += 1,
                STATUS_RUNNING => running += 1,
                _ => pending += 1,
            }
        }
        self.passed_count = passed;
        self.failed_count = failed;
        self.skipped_count = skipped;
        self.running_count = running;
        self.total_count = self.checks.len() as i64;
        if finished {
            let now = Utc::now();
            self.finished_at = Some(now);
            if let Some(started) = self.started_at {
                self.duration_ms = (now - started).num_milliseconds().max(0);
            }
            self.status = if self.total_count == 0 {
                STATUS_SKIPPED
            } else if self.failed_count > 0 {
                STATUS_FAILED
            } else if self.gates_skipped {
                STATUS_SKIPPED
            } else {
                STATUS_PASSED
            }
            .into();
            return;
        }
        self.status = if self.running_count > 0 || pending > 0 {
            STATUS_RUNNING
        } else if self.failed_count > 0 {
            STATUS_FAILED
        } else if self.total_count == 0 {
            STATUS_SKIPPED
        } else {
            STATUS_PASSED
        }
        .into();
    }

    /// Updates the matching check in place (or appends it) and recounts.
    pub fn set_check(&mut self, res: GateResult) {
        if let Some(c) = self.checks.iter_mut().find(|c| c.id == res.id) {
            *c = res;
        } else {
            self.checks.push(res);
        }
        self.recount(false);
    }
}

fn base_result(id: &str) -> GateResult {
    let d = gate_descriptor(id);
    GateResult {
        id: id.to_string(),
        name: d.map(|d| d.name.to_string()).unwrap_or_default(),
        tier: d.map(|d| d.tier).unwrap_or_default(),
        category: d.map(|d| d.category.to_string()).unwrap_or_default(),
        blocking: true,
        ..GateResult::default()
    }
}

/// Checks the PR title length, single-line format and the presence of all
/// required Markdown sections in the body.
pub fn check_pr_contract(p: &Policy, title: &str, body: &str, draft: bool) -> GateResult {
    let mut res = base_result(GATE_PR_CONTRACT);
    let title = title.trim();
    let max_title = if p.max_title_length <= 0 {
        DEFAULT_MAX_TITLE_LENGTH
    } else {
        p.max_title_length
    };
    let mut problems = Vec::new();
    let title_runes = title.chars().count() as i64;
    if title.is_empty() {
        problems.push("PR title is empty".to_string());
    } else if title_runes > max_title {
        problems.push(format!(
            "PR title is {title_runes} chars (limit {max_title})"
        ));
    }
    if title.contains('\n') {
        problems.push("PR title must be a single line".into());
    }
    let required: Vec<String> = if p.required_sections.is_empty() {
        DEFAULT_REQUIRED_SECTIONS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        p.required_sections.clone()
    };
    let missing: Vec<&str> = required
        .iter()
        .filter(|s| !body_has_section(body, s))
        .map(String::as_str)
        .collect();
    let exempt = draft && p.is_draft_exempt();
    if !missing.is_empty() && !exempt {
        problems.push(format!("missing PR body sections: {}", missing.join(", ")));
    }
    if !problems.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary = problems.join("; ");
        res.detail = format!(
            "Title ({title_runes}/{max_title} chars): {}\nRequired sections: {}",
            go_quote(title),
            required.join(", ")
        );
        return res;
    }
    res.status = STATUS_PASSED.into();
    res.summary = if exempt && !missing.is_empty() {
        format!("Title {title_runes}/{max_title} chars (draft exempt from body sections)")
    } else {
        format!(
            "Title {title_runes}/{max_title} chars · {}/{} sections present",
            required.len(),
            required.len()
        )
    };
    res
}

fn body_has_section(body: &str, section: &str) -> bool {
    let target = section.trim().to_lowercase();
    if target.is_empty() {
        return true;
    }
    for raw in body.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        // Markdown headings (`## Problem`), bold labels (`**Problem:**`) or
        // plain label lines (`Risk:`).
        let trimmed = line
            .trim_start_matches('#')
            .trim()
            .trim_matches(|c| matches!(c, '*' | '_' | '`' | ' '));
        let lower = trimmed.to_lowercase();
        if lower == target
            || lower.starts_with(&format!("{target}:"))
            || lower.starts_with(&format!("{target}/"))
            || lower.starts_with(&format!("{target} /"))
            || lower.starts_with(&format!("{target} "))
        {
            // A heading, bold prefix or colon, so a casual word doesn't match.
            if line.starts_with('#')
                || line.starts_with("**")
                || line.starts_with("__")
                || line.contains(':')
            {
                return true;
            }
        }
    }
    false
}

/// Line and file caps over non-ignored changed files.
pub fn check_diff_budget(
    p: &Policy,
    cfg: &RepoConfig,
    files: &[DiffFile],
    draft: bool,
) -> GateResult {
    let mut res = base_result(GATE_DIFF_BUDGET);
    let ignore = merge_unique_strings(&[DEFAULT_IGNORE_GLOBS, &str_refs(&cfg.ignore_globs)]);
    let max_lines = if p.max_changed_lines <= 0 {
        DEFAULT_MAX_CHANGED_LINES
    } else {
        p.max_changed_lines
    };
    let max_files = if p.max_changed_files <= 0 {
        DEFAULT_MAX_CHANGED_FILES
    } else {
        p.max_changed_files
    };
    let (mut counted_files, mut counted_lines, mut ignored_files) = (0i64, 0i64, 0i64);
    for f in files {
        if match_any_glob(&ignore, &f.path) {
            ignored_files += 1;
            continue;
        }
        counted_files += 1;
        counted_lines += f.additions + f.deletions;
    }
    if draft && p.is_draft_exempt() {
        res.status = STATUS_SKIPPED.into();
        res.summary =
            format!("Draft PR exempt ({counted_lines} lines across {counted_files} files)");
        return res;
    }
    let mut over = Vec::new();
    if counted_lines > max_lines {
        over.push(format!(
            "{counted_lines} changed lines exceeds cap of {max_lines}"
        ));
    }
    if counted_files > max_files {
        over.push(format!(
            "{counted_files} changed files exceeds cap of {max_files}"
        ));
    }
    if !over.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary = over.join("; ");
        res.detail = format!(
            "Counted {counted_lines} lines across {counted_files} files ({ignored_files} generated/lock files excluded). Split into smaller PRs or open as draft."
        );
        return res;
    }
    res.status = STATUS_PASSED.into();
    res.summary = format!("{counted_lines}/{max_lines} lines · {counted_files}/{max_files} files");
    res
}

fn str_refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// At least one test file change whenever production source files change
/// (docs, configs and generated/ignored files aside).
pub fn check_test_paired(cfg: &RepoConfig, files: &[DiffFile]) -> GateResult {
    let mut res = base_result(GATE_TEST_PAIRED);
    let ignore = merge_unique_strings(&[DEFAULT_IGNORE_GLOBS, &str_refs(&cfg.ignore_globs)]);
    let test_globs = merge_unique_strings(&[DEFAULT_TEST_GLOBS, &str_refs(&cfg.test_globs)]);
    let mut prod = Vec::new();
    let mut tests = Vec::new();
    for f in files {
        if f.status == "deleted" || match_any_glob(&ignore, &f.path) {
            continue;
        }
        if match_any_glob(&test_globs, &f.path) {
            tests.push(f.path.as_str());
            continue;
        }
        if is_production_source_file(&f.path) {
            prod.push(f.path.as_str());
        }
    }
    if prod.is_empty() {
        res.status = STATUS_SKIPPED.into();
        res.summary = "No production source files changed (docs/config only)".into();
        return res;
    }
    if tests.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary = format!(
            "{} production file(s) changed with 0 test files updated",
            prod.len()
        );
        let shown = prod.get(..prod.len().min(8)).unwrap_or_default();
        res.detail = format!(
            "Changed production files without tests:\n- {}",
            shown.join("\n- ")
        );
        return res;
    }
    res.status = STATUS_PASSED.into();
    res.summary = format!(
        "{} test file(s) paired with {} source file(s)",
        tests.len(),
        prod.len()
    );
    res
}

/// Go's `path.Ext`.
fn path_ext(p: &str) -> &str {
    let base_start = p.rfind('/').map_or(0, |i| i + 1);
    match p.rfind('.') {
        Some(i) if i >= base_start => p.get(i..).unwrap_or_default(),
        _ => "",
    }
}

fn is_production_source_file(rel: &str) -> bool {
    matches!(
        path_ext(rel).to_lowercase().as_str(),
        ".go"
            | ".swift"
            | ".ts"
            | ".tsx"
            | ".js"
            | ".jsx"
            | ".mjs"
            | ".cjs"
            | ".py"
            | ".rs"
            | ".rb"
            | ".java"
            | ".kt"
            | ".kts"
            | ".cs"
            | ".cpp"
            | ".cc"
            | ".c"
            | ".h"
            | ".hpp"
            | ".php"
            | ".scala"
            | ".ex"
            | ".exs"
            | ".zig"
            | ".sql"
    )
}

/// Scans added diff lines with ingestguard (secrets, bidi overrides) and the
/// repository's forbidden patterns.
pub fn check_secrets_and_patterns(cfg: &RepoConfig, files: &[DiffFile]) -> GateResult {
    let mut res = base_result(GATE_NO_SECRETS_AND_PATTERNS);
    // A rule that can't compile must not go quietly unenforced (Go's RE2
    // accepts some patterns the regex crate rejects), so fail the gate.
    let mut custom: Vec<(&super::config::PatternRule, Regex)> = Vec::new();
    for r in &cfg.forbidden_patterns {
        match compile_pattern(&r.pattern) {
            Ok(re) => custom.push((r, re)),
            Err(err) => {
                res.status = STATUS_FAILED.into();
                res.summary = format!("forbidden pattern {} couldn't be compiled", r.id);
                res.detail = format!("forbidden pattern {} couldn't be compiled: {err}", r.id);
                return res;
            }
        }
    }

    let mut violations = Vec::new();
    let (mut secret_hits, mut pattern_hits) = (0, 0);
    for f in files {
        let added = extract_added_lines(&f.patch);
        if added.is_empty() {
            continue;
        }
        // 1. Built-in secret / dangerous token scan on added lines.
        let joined = added.join("\n");
        let scan = ingestguard::scan(Surface::Pack, &[joined]);
        for finding in &scan.findings {
            // Secrets and invisible bidi tricks only, so prompt-template code
            // doesn't trigger prompt-injection hits.
            if finding.category == "secret" || finding.category == "obfuscation" {
                secret_hits += 1;
                violations.push(format!(
                    "{}: {} ({})",
                    f.path, finding.rule, finding.snippet
                ));
            }
        }
        // 2. Repo-configured forbidden regex patterns.
        for (rule, re) in &custom {
            if !rule.paths.is_empty() && !match_any_glob(&rule.paths, &f.path) {
                continue;
            }
            if !rule.exclude_paths.is_empty() && match_any_glob(&rule.exclude_paths, &f.path) {
                continue;
            }
            if let Some(line) = added.iter().find(|l| re.is_match(l)) {
                pattern_hits += 1;
                let msg = if rule.message.is_empty() {
                    &rule.name
                } else {
                    &rule.message
                };
                let mut snippet = line.trim().to_string();
                if snippet.len() > 100 {
                    let mut cut = 97;
                    while !snippet.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    snippet.truncate(cut);
                    snippet.push_str("...");
                }
                violations.push(format!("{} [{}]: {msg} — `{snippet}`", f.path, rule.id));
            }
        }
    }
    if !violations.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary =
            format!("{secret_hits} secret hit(s), {pattern_hits} forbidden pattern hit(s)");
        if violations.len() > 12 {
            let more = violations.len() - 12;
            violations.truncate(12);
            violations.push(format!("... and {more} more"));
        }
        res.detail = violations.join("\n");
        return res;
    }
    res.status = STATUS_PASSED.into();
    res.summary = if custom.is_empty() {
        "0 secrets or forbidden patterns in added lines".into()
    } else {
        format!(
            "0 secrets · 0 matches across {} repo pattern rule(s)",
            custom.len()
        )
    };
    res
}

fn extract_added_lines(patch: &str) -> Vec<&str> {
    patch
        .split('\n')
        .filter(|l| !l.starts_with("+++"))
        .filter_map(|l| l.strip_prefix('+'))
        .collect()
}

/// A category's commands whose `when_changed` globs match a changed file
/// (or that have none, which always run).
pub fn match_changed_commands(cmds: &[CommandSpec], changed: &[String]) -> Vec<CommandSpec> {
    cmds.iter()
        .filter(|c| {
            c.when_changed.is_empty() || changed.iter().any(|p| match_any_glob(&c.when_changed, p))
        })
        .cloned()
        .collect()
}

fn norm_path(p: &str) -> &str {
    let p = p.trim();
    p.strip_prefix("./").unwrap_or(p)
}

/// Whether any changed path touches `.vesper/gates.yaml/.yml`.
pub fn diff_modifies_gates_config<S: AsRef<str>>(paths: &[S]) -> bool {
    paths.iter().any(|p| {
        let n = norm_path(p.as_ref());
        n == ".vesper/gates.yaml" || n == ".vesper/gates.yml"
    })
}

/// Whether any changed path is a GitHub Actions workflow.
pub fn diff_modifies_workflows<S: AsRef<str>>(paths: &[S]) -> bool {
    paths
        .iter()
        .any(|p| norm_path(p.as_ref()).starts_with(".github/workflows/"))
}

/// Converts raw `git diff -p` output into diff files for in-turn evaluation.
pub fn parse_unified_diff(raw: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut cur: Option<DiffFile> = None;
    let mut buf = String::new();
    let mut flush = |cur: &mut Option<DiffFile>, buf: &mut String| {
        if let Some(mut f) = cur.take() {
            f.patch = std::mem::take(buf);
            files.push(f);
        }
        buf.clear();
    };
    for line in raw.split('\n') {
        if line.starts_with("diff --git ") {
            flush(&mut cur, &mut buf);
            let parts: Vec<&str> = line.split_whitespace().collect();
            let p = parts
                .get(3)
                .map(|s| s.strip_prefix("b/").unwrap_or(s).to_string())
                .unwrap_or_default();
            cur = Some(DiffFile {
                path: p,
                status: "modified".into(),
                ..DiffFile::default()
            });
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };
        if line.starts_with("new file mode") {
            f.status = "added".into();
        } else if line.starts_with("deleted file mode") {
            f.status = "deleted".into();
        } else if let Some(to) = line.strip_prefix("rename to ") {
            f.status = "renamed".into();
            f.path = to.trim().to_string();
        } else if let Some(p) = line.strip_prefix("+++ b/") {
            f.path = p.trim().to_string();
        } else if line.starts_with('+') && !line.starts_with("+++") {
            f.additions += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            f.deletions += 1;
        }
        buf.push_str(line);
        buf.push('\n');
    }
    flush(&mut cur, &mut buf);
    files
}

/// The last `max_bytes` of command output for concise receipts.
pub fn clip_tail(s: &str, max_bytes: usize) -> String {
    let s = s.trim();
    if max_bytes == 0 || s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("…\n{}", s.get(start..).unwrap_or_default().trim())
}
