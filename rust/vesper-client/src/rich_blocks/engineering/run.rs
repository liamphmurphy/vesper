//! `run`: a command and what it printed, one or more runs (a failing repro, then the passing
//! fix). JSON, or raw text where each `$ ` line starts a run.

mod reader;
#[cfg(test)]
mod tests;

use super::json::{self, Obj};
use super::text::{self, clamped};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRun {
    pub title: Option<String>,
    pub runs: Vec<RbRunEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRunEntry {
    pub label: Option<String>,
    pub command: String,
    pub exit_code: Option<i64>,
    pub duration_ms: Option<f64>,
    pub summary: Option<RbRunSummary>,
    pub failures: Vec<RbRunFailure>,
    pub output: Option<String>,
}

/// Test counts. Each count a block or a runner's totals line gives is clamped; counts summed
/// across a pytest or jest line aren't, as in Swift (`Summary.passed += n`), so the shell must
/// set these fields as they are rather than through a clamping initializer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct RbRunSummary {
    pub passed: i64,
    pub failed: i64,
    pub skipped: i64,
}

impl RbRunSummary {
    fn clamped(passed: i64, failed: i64, skipped: i64) -> Self {
        RbRunSummary {
            passed: clamped(passed),
            failed: clamped(failed),
            skipped: clamped(skipped),
        }
    }

    fn total(&self) -> i64 {
        self.passed + self.failed + self.skipped
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbRunFailure {
    pub name: String,
    pub message: Option<String>,
    /// `path:line`.
    pub location: Option<String>,
}

/// What a command's output says about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OutputAnalysis {
    pub summary: Option<RbRunSummary>,
    pub failures: Vec<RbRunFailure>,
    pub exit_code: Option<i64>,
    pub duration_ms: Option<f64>,
}

/// Reads test counts, failures, the exit status and the duration from Go test, XCTest, pytest,
/// jest/vitest and cargo output. Totals a runner prints at the end win over counting its
/// per-test lines; the exit code is only taken when the output states it.
pub(crate) fn analyze(output: &str) -> OutputAnalysis {
    let mut reader = reader::Reader::default();
    for line in text::lines(output) {
        reader.read(&line);
    }
    reader.result()
}

/// Parses a `run` fence body.
#[uniffi::export]
pub fn parse_rb_run(source: String) -> Result<RbRun, RbError> {
    if !json::looks_like_json(&source) {
        return parse_raw(&source);
    }
    let obj = json::object(&source, "run")?;
    let runs: Vec<RbRunEntry> = json::objects(&obj, &["runs"])
        .into_iter()
        .filter_map(run_from)
        .collect();
    if runs.is_empty() {
        return Err(RbError::invalid(
            "A run block needs a runs list, each run with a command.",
        ));
    }
    Ok(RbRun {
        title: json::string(&obj, &["title"]),
        runs,
    })
}

fn run_from(obj: &Obj) -> Option<RbRunEntry> {
    let command = json::string(obj, &["command", "cmd"])?;
    let output = obj
        .get("output")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut summary = obj.get("summary").and_then(|v| v.as_object()).map(|s| {
        RbRunSummary::clamped(
            json::int(s, &["passed"]).unwrap_or(0),
            json::int(s, &["failed"]).unwrap_or(0),
            json::int(s, &["skipped"]).unwrap_or(0),
        )
    });
    let mut failures: Vec<RbRunFailure> = json::objects(obj, &["failures"])
        .into_iter()
        .filter_map(|f| {
            let name = json::string(f, &["name", "test"]);
            let message = json::string(f, &["message"]);
            let location = json::string(f, &["location"]);
            let label = name
                .or_else(|| location.clone())
                .or_else(|| message.as_ref().map(|_| "Failure".to_string()))?;
            Some(RbRunFailure {
                name: label,
                message,
                location,
            })
        })
        .collect();
    let mut exit_code = json::int(obj, &["exitCode", "exit"]);
    let mut duration_ms = text::duration(json::number(obj, &["durationMs"]));
    // A block that gave the output but not what it says fills the gaps from it; what the persona
    // wrote always wins.
    if let Some(output) = &output {
        let derived = analyze(output);
        if summary.is_none() {
            summary = derived.summary;
        }
        if failures.is_empty() {
            failures = derived.failures;
        }
        if exit_code.is_none() {
            exit_code = derived.exit_code;
        }
        if duration_ms.is_none() {
            duration_ms = derived.duration_ms;
        }
    }
    Some(RbRunEntry {
        label: json::string(obj, &["label"]),
        command,
        exit_code,
        duration_ms,
        summary,
        failures,
        output,
    })
}

/// Raw text: each line starting with `$ ` begins a run, and the lines after it are its output.
fn parse_raw(code: &str) -> Result<RbRun, RbError> {
    let lines = text::lines(code);
    let lines: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .skip_while(|l| text::is_blank(l))
        .collect();
    if !lines.first().is_some_and(|l| l.starts_with("$ ")) {
        return Err(RbError::invalid(
            "A run block needs a command: start raw text with a `$ ` line.",
        ));
    }
    let mut runs = Vec::new();
    let mut command = String::new();
    let mut output: Vec<&str> = Vec::new();
    let flush = |command: &str, output: &mut Vec<&str>, runs: &mut Vec<RbRunEntry>| {
        while output.last().is_some_and(|l| text::is_blank(l)) {
            output.pop();
        }
        let text = output.join("\n");
        let derived = analyze(&text);
        runs.push(RbRunEntry {
            label: None,
            command: command.to_string(),
            exit_code: derived.exit_code,
            duration_ms: derived.duration_ms,
            summary: derived.summary,
            failures: derived.failures,
            output: (!text.is_empty()).then_some(text),
        });
    };
    for line in lines {
        if let Some(rest) = line.strip_prefix("$ ") {
            if !command.is_empty() {
                flush(&command, &mut output, &mut runs);
            }
            command = text::trimmed(rest);
            output.clear();
        } else {
            output.push(line);
        }
    }
    if !command.is_empty() {
        flush(&command, &mut output, &mut runs);
    }
    if runs.is_empty() {
        return Err(RbError::invalid("A run block needs a command after `$ `."));
    }
    Ok(RbRun { title: None, runs })
}
