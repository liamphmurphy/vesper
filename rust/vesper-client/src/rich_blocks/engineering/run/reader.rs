//! Reads test runner output line by line. Each runner's lines are distinctive enough that one
//! pass can read them all without first guessing which runner printed them.

use std::collections::{HashMap, HashSet};

use super::{OutputAnalysis, RbRunFailure, RbRunSummary};
use crate::rich_blocks::engineering::text::{self, clamped_count, swift_double, swift_int};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone)]
struct TestResult {
    name: String,
    status: Status,
    location: Option<String>,
    messages: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct XCTestTotals {
    executed: i64,
    skipped: i64,
    failed: i64,
    seconds: Option<f64>,
}

#[derive(Debug, Default)]
pub(super) struct Reader {
    results: Vec<TestResult>,
    index_by_name: HashMap<String, usize>,
    /// Messages read before their test's result line (go test -v prints them first).
    pending: HashMap<String, (Option<String>, Vec<String>)>,
    current_go_test: Option<String>,
    last_result_name: Option<String>,
    last_message_target: Option<String>,
    last_message_indent: usize,
    cargo_panic_target: Option<String>,

    xctest_totals: Option<XCTestTotals>,
    cargo_totals: Option<RbRunSummary>,
    cargo_seconds: Option<f64>,
    pytest_totals: Option<(RbRunSummary, Option<f64>)>,
    jest_totals: Option<RbRunSummary>,
    jest_seconds: Option<f64>,
    package_seconds: Vec<f64>,
    exit_code: Option<i64>,
}

impl Reader {
    pub fn read(&mut self, line: &str) {
        if self.read_go(line)
            || self.read_xctest(line)
            || self.read_cargo(line)
            || self.read_pytest(line)
            || self.read_jest(line)
        {
            return;
        }
        if let Some(m) = regex!(
            r"^\s*(?:exit status|Process completed with exit code|exited with code) (\d+)\.?\s*$"
        )
        .captures(line)
            && let Some(code) = swift_int(&m[1])
        {
            self.exit_code = Some(code);
        }
    }

    // MARK: Go test

    fn read_go(&mut self, line: &str) -> bool {
        if let Some(m) = regex!(r"^=== (?:RUN|CONT|PAUSE|NAME)\s+(\S+)\s*$").captures(line) {
            self.current_go_test = Some(m[1].to_string());
            self.last_result_name = None;
            self.last_message_target = None;
            return true;
        }
        if let Some(m) =
            regex!(r"^\s*--- (FAIL|PASS|SKIP): (.+?)(?: \((\d+(?:\.\d+)?)s\))?\s*$").captures(line)
        {
            let status = match &m[1] {
                "FAIL" => Status::Failed,
                "PASS" => Status::Passed,
                _ => Status::Skipped,
            };
            let name = m[2].to_string();
            self.record(&name, status);
            if let Some((location, messages)) = self.pending.remove(&name)
                && let Some(&i) = self.index_by_name.get(&name)
            {
                let r = &mut self.results[i];
                if r.location.is_none() {
                    r.location = location;
                }
                r.messages.splice(0..0, messages);
            }
            self.last_result_name = Some(name);
            self.last_message_target = None;
            return true;
        }
        if let Some(m) = regex!(r"^(\s+)([\w./\\-]+\.go):(\d+): ?(.*)$").captures(line) {
            let Some(target) = self
                .last_result_name
                .clone()
                .or_else(|| self.current_go_test.clone())
            else {
                return true;
            };
            let location = format!("{}:{}", &m[2], &m[3]);
            let message = m[4].to_string();
            match self.index_by_name.get(&target) {
                Some(&i) if self.last_result_name.as_ref() == Some(&target) => {
                    let r = &mut self.results[i];
                    if r.location.is_none() {
                        r.location = Some(location);
                    }
                    r.messages.push(message);
                }
                _ => {
                    let entry = self.pending.entry(target.clone()).or_default();
                    if entry.0.is_none() {
                        entry.0 = Some(location);
                    }
                    entry.1.push(message);
                }
            }
            self.last_message_target = Some(target);
            self.last_message_indent = text::indent(line);
            return true;
        }
        if let Some(target) = self.last_message_target.clone()
            && !text::is_blank(line)
            && text::indent(line) > self.last_message_indent
        {
            let text = text::trimmed(line);
            let attached = match self.index_by_name.get(&target) {
                Some(&i)
                    if self.last_result_name.as_ref() == Some(&target)
                        && !self.results[i].messages.is_empty() =>
                {
                    if let Some(last) = self.results[i].messages.last_mut() {
                        last.push('\n');
                        last.push_str(&text);
                    }
                    true
                }
                _ => false,
            };
            if !attached
                && let Some(entry) = self.pending.get_mut(&target)
                && let Some(last) = entry.1.last_mut()
            {
                last.push('\n');
                last.push_str(&text);
            }
            return true;
        }
        if let Some(m) = regex!(r"^(?:ok|FAIL)\s+\S+\s+(\d+(?:\.\d+)?)s\s*$").captures(line)
            && let Some(seconds) = swift_double(&m[1])
        {
            self.package_seconds.push(seconds);
            self.reset_go_context();
            return true;
        }
        if !text::is_blank(line) && text::indent(line) == 0 {
            self.reset_go_context();
        }
        false
    }

    fn reset_go_context(&mut self) {
        self.last_result_name = None;
        self.last_message_target = None;
    }

    // MARK: XCTest

    fn read_xctest(&mut self, line: &str) -> bool {
        if let Some(m) = regex!(r"Test Case '([^']+)' (passed|failed|skipped)").captures(line) {
            let status = match &m[2] {
                "passed" => Status::Passed,
                "failed" => Status::Failed,
                _ => Status::Skipped,
            };
            self.record(&xctest_name(&m[1]), status);
            return true;
        }
        if let Some(m) =
            regex!(r"^\s*(.+?):(\d+): error: (-\[[^\]]+\]|[\w.]+) : (.*)$").captures(line)
        {
            let i = self.record(&xctest_name(&m[3]), Status::Failed);
            let r = &mut self.results[i];
            if r.location.is_none() {
                r.location = Some(format!("{}:{}", &m[1], &m[2]));
            }
            r.messages.push(m[4].to_string());
            return true;
        }
        if let Some(m) = regex!(
            r"Executed (\d+) tests?, with (?:(\d+) tests? skipped and )?(\d+) failures?(?: \(\d+ unexpected\))?(?: in (\d+(?:\.\d+)?))?"
        )
        .captures(line)
        {
            self.xctest_totals = Some(XCTestTotals {
                executed: clamped_count(&m[1]).unwrap_or(0),
                skipped: m
                    .get(2)
                    .and_then(|s| clamped_count(s.as_str()))
                    .unwrap_or(0),
                failed: clamped_count(&m[3]).unwrap_or(0),
                seconds: m.get(4).and_then(|s| swift_double(s.as_str())),
            });
            return true;
        }
        false
    }

    // MARK: cargo

    fn read_cargo(&mut self, line: &str) -> bool {
        if let Some(m) =
            regex!(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored.*$")
                .captures(line)
        {
            let add = RbRunSummary::clamped(
                clamped_count(&m[1]).unwrap_or(0),
                clamped_count(&m[2]).unwrap_or(0),
                clamped_count(&m[3]).unwrap_or(0),
            );
            let prior = self.cargo_totals.unwrap_or_default();
            self.cargo_totals = Some(RbRunSummary::clamped(
                prior.passed + add.passed,
                prior.failed + add.failed,
                prior.skipped + add.skipped,
            ));
            if let Some(t) = regex!(r"finished in (\d+(?:\.\d+)?)s").captures(line)
                && let Some(seconds) = swift_double(&t[1])
            {
                self.cargo_seconds = Some(self.cargo_seconds.unwrap_or(0.0) + seconds);
            }
            return true;
        }
        if let Some(m) = regex!(r"^test (\S+) \.\.\. (FAILED|ok|ignored).*$").captures(line) {
            let status = match &m[2] {
                "FAILED" => Status::Failed,
                "ok" => Status::Passed,
                _ => Status::Skipped,
            };
            self.record(&m[1], status);
            return true;
        }
        // Rust 1.73+: `thread 'name' panicked at src/lib.rs:10:5:` with the message on the next
        // line; older: `thread 'name' panicked at 'message', src/lib.rs:10:5`.
        if let Some(m) =
            regex!(r"^thread '(.+?)' panicked at '(.*)', (.+?):(\d+):\d+\s*$").captures(line)
        {
            let i = self.record(&m[1], Status::Failed);
            let r = &mut self.results[i];
            if r.location.is_none() {
                r.location = Some(format!("{}:{}", &m[3], &m[4]));
            }
            r.messages.push(m[2].to_string());
            return true;
        }
        if let Some(m) =
            regex!(r"^thread '(.+?)' panicked at (.+?):(\d+):\d+:?\s*(.*)$").captures(line)
        {
            let i = self.record(&m[1], Status::Failed);
            let r = &mut self.results[i];
            if r.location.is_none() {
                r.location = Some(format!("{}:{}", &m[2], &m[3]));
            }
            if !m[4].is_empty() {
                r.messages.push(m[4].to_string());
            }
            self.cargo_panic_target = m[4].is_empty().then(|| m[1].to_string());
            return true;
        }
        if let Some(target) = self.cargo_panic_target.take()
            && !text::is_blank(line)
            && let Some(&i) = self.index_by_name.get(&target)
        {
            self.results[i].messages.push(text::trimmed(line));
            return true;
        }
        false
    }

    // MARK: pytest

    fn read_pytest(&mut self, line: &str) -> bool {
        if let Some(m) = regex!(r"^(?:FAILED|ERROR) (\S+?)::(\S+)(?: - (.*))?$").captures(line) {
            let i = self.record(&m[2], Status::Failed);
            let r = &mut self.results[i];
            if r.location.is_none() {
                r.location = Some(m[1].to_string());
            }
            if let Some(message) = m.get(3) {
                r.messages.push(message.as_str().to_string());
            }
            return true;
        }
        // `==== 1 failed, 10 passed, 2 skipped in 0.12s ====`
        if !line.contains(" in ")
            || !regex!(r"\d+ (?:passed|failed|skipped|errors?|xfailed|xpassed)").is_match(line)
        {
            return false;
        }
        let Some(time) = regex!(r"in (\d+(?:\.\d+)?)s").captures(line) else {
            return false;
        };
        let mut summary = RbRunSummary::default();
        for m in
            regex!(r"(\d+) (passed|failed|skipped|errors?|xfailed|xpassed)").captures_iter(line)
        {
            let n = clamped_count(&m[1]).unwrap_or(0);
            match &m[2] {
                "passed" | "xpassed" => summary.passed += n,
                "failed" | "error" | "errors" => summary.failed += n,
                _ => summary.skipped += n,
            }
        }
        self.pytest_totals = Some((summary, swift_double(&time[1])));
        true
    }

    // MARK: jest / vitest

    fn read_jest(&mut self, line: &str) -> bool {
        // jest: `Tests:       1 failed, 14 passed, 15 total`; vitest: ` Tests  1 failed | 14 passed (15)`.
        if regex!(r"^\s*Tests:?\s+\d+ .*$").is_match(line) {
            let mut summary = RbRunSummary::default();
            for m in regex!(r"(\d+) (passed|failed|skipped|todo|pending)").captures_iter(line) {
                let n = clamped_count(&m[1]).unwrap_or(0);
                match &m[2] {
                    "passed" => summary.passed += n,
                    "failed" => summary.failed += n,
                    _ => summary.skipped += n,
                }
            }
            if summary.total() > 0 {
                self.jest_totals = Some(summary);
            }
            return true;
        }
        if let Some(m) =
            regex!(r"^\s*(?:Time:|Duration)\s+(\d+(?:\.\d+)?)\s*(ms|s)\b.*$").captures(line)
            && let Some(n) = swift_double(&m[1])
        {
            self.jest_seconds = Some(if &m[2] == "ms" { n / 1000.0 } else { n });
            return true;
        }
        if let Some(m) = regex!(r"^\s*● (.+ › .+)$").captures(line) {
            self.record(&text::trimmed(&m[1]), Status::Failed);
            return true;
        }
        false
    }

    // MARK: Result

    fn record(&mut self, name: &str, status: Status) -> usize {
        if let Some(&i) = self.index_by_name.get(name) {
            // A later verdict wins, except that a recorded failure stays failed.
            if self.results[i].status != Status::Failed {
                self.results[i].status = status;
            }
            return i;
        }
        self.results.push(TestResult {
            name: name.to_string(),
            status,
            location: None,
            messages: Vec::new(),
        });
        self.index_by_name
            .insert(name.to_string(), self.results.len() - 1);
        self.results.len() - 1
    }

    pub fn result(self) -> OutputAnalysis {
        // Go prints a parent test's verdict after its subtests'; counting both would count one
        // failure twice, so a parent with subtests counts only through them.
        let mut parents = HashSet::new();
        for r in &self.results {
            let mut name = r.name.as_str();
            while let Some(slash) = name.rfind('/') {
                name = &name[..slash];
                parents.insert(name.to_string());
            }
        }
        let leaves: Vec<&TestResult> = self
            .results
            .iter()
            .filter(|r| !parents.contains(&r.name) || !r.messages.is_empty())
            .collect();
        let failures = leaves
            .iter()
            .filter(|r| r.status == Status::Failed)
            .map(|r| RbRunFailure {
                name: r.name.clone(),
                message: (!r.messages.is_empty()).then(|| r.messages.join("\n")),
                location: r.location.clone(),
            })
            .collect();
        let count =
            |rs: &[&TestResult], s: Status| rs.iter().filter(|r| r.status == s).count() as i64;

        let mut summary = None;
        let mut seconds = None;
        if let Some(x) = self.xctest_totals {
            // XCTest's "N failures" counts failed assertions, not tests: one test can fail
            // several times. The per-test lines, when there are any, give the failed tests.
            let failed = if self.results.is_empty() {
                x.failed
            } else {
                self.results
                    .iter()
                    .filter(|r| r.status == Status::Failed)
                    .count() as i64
            };
            summary = Some(RbRunSummary::clamped(
                x.executed - failed - x.skipped,
                failed,
                x.skipped,
            ));
            seconds = x.seconds;
        } else if let Some(c) = self.cargo_totals {
            summary = Some(c);
            seconds = self.cargo_seconds;
        } else if let Some((s, secs)) = self.pytest_totals {
            summary = Some(s);
            seconds = secs;
        } else if let Some(j) = self.jest_totals {
            summary = Some(j);
            seconds = self.jest_seconds;
        } else if !leaves.is_empty() {
            summary = Some(RbRunSummary::clamped(
                count(&leaves, Status::Passed),
                count(&leaves, Status::Failed),
                count(&leaves, Status::Skipped),
            ));
        }
        if seconds.is_none() && self.package_seconds.len() == 1 {
            seconds = Some(self.package_seconds[0]);
        }
        OutputAnalysis {
            summary,
            failures,
            exit_code: self.exit_code,
            duration_ms: text::duration(seconds.map(|s| s * 1000.0)),
        }
    }
}

/// `-[Suite testName]` (Darwin) and `Suite.testName` (Linux) both read as `Suite.testName`.
fn xctest_name(raw: &str) -> String {
    match regex!(r"^-\[(?:\S+\.)?(\S+) (\S+)\]$").captures(raw) {
        Some(m) => format!("{}.{}", &m[1], &m[2]),
        None => raw.to_string(),
    }
}
