//! What the engineering cards derive for display from a parsed block: run outcomes and
//! durations, changeset totals, stack trace folding, log level counts and filtering, code tour
//! captions, cron schedules in plain English, and every kind's markdown fallback. VesperCore's
//! specs are typealiases over the `Rb*` records and read these instead of computing in Swift.
//! The clock and time zones (a cron schedule's next runs) stay with the Swift shell.

use super::changeset::{RbChangeStatus, RbChangeset};
use super::code_tour::{RbCodeTour, RbCodeTourStep};
use super::cron::{RbCron, RbCronSchedule};
use super::logs::{RbLogLevel, RbLogLine, RbLogs};
use super::run::{RbRun, RbRunEntry, RbRunSummary};
use super::stacktrace::{RbStackFrame, RbStacktrace};
use super::text::{self, DURATION_LIMIT_MS};

// MARK: - Shared text

/// "a", "a and b", "a, b and c".
fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A fenced code block whose fence is longer than any backtick run inside, so pasted output with
/// fences of its own can't close it early.
fn fenced(body: &str, info: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in body.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}{info}\n{body}\n{fence}")
}

/// The text's lines, CRLF folded to LF.
#[uniffi::export]
pub fn rb_text_lines(text: String) -> Vec<String> {
    text::lines(&text)
}

// MARK: - run

/// Whether a run passed, from its exit code or, without one, its test counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum RbRunOutcome {
    Passed,
    Failed,
}

/// A run's header values.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbRunEntryDisplay {
    pub outcome: Option<RbRunOutcome>,
    /// The pill text: "exit 1", or "failed"/"passed" when only the counts are known.
    pub outcome_label: Option<String>,
    pub output_line_count: i64,
    pub duration_text: Option<String>,
}

fn run_outcome(entry: &RbRunEntry) -> Option<RbRunOutcome> {
    if let Some(code) = entry.exit_code {
        return Some(if code == 0 {
            RbRunOutcome::Passed
        } else {
            RbRunOutcome::Failed
        });
    }
    let summary = entry.summary?;
    if summary.passed + summary.failed + summary.skipped <= 0 {
        return None;
    }
    Some(if summary.failed > 0 {
        RbRunOutcome::Failed
    } else {
        RbRunOutcome::Passed
    })
}

#[uniffi::export]
pub fn rb_run_entry_display(entry: RbRunEntry) -> RbRunEntryDisplay {
    run_entry_display(&entry)
}

fn run_entry_display(entry: &RbRunEntry) -> RbRunEntryDisplay {
    let outcome = run_outcome(entry);
    let outcome_label = match (entry.exit_code, outcome) {
        (Some(code), _) => Some(format!("exit {code}")),
        (None, Some(RbRunOutcome::Passed)) => Some("passed".into()),
        (None, Some(RbRunOutcome::Failed)) => Some("failed".into()),
        (None, None) => None,
    };
    let output_line_count = match entry.output.as_deref() {
        Some(out) if !out.is_empty() => text::lines(out).len() as i64,
        _ => 0,
    };
    RbRunEntryDisplay {
        outcome,
        outcome_label,
        output_line_count,
        duration_text: entry.duration_ms.map(rb_run_format_duration),
    }
}

/// "14 passed · 1 failed · 2 skipped", naming only the counts that aren't zero.
#[uniffi::export]
pub fn rb_run_summary_text(summary: RbRunSummary) -> String {
    let mut parts = Vec::new();
    if summary.passed > 0 {
        parts.push(format!("{} passed", summary.passed));
    }
    if summary.failed > 0 {
        parts.push(format!("{} failed", summary.failed));
    }
    if summary.skipped > 0 {
        parts.push(format!("{} skipped", summary.skipped));
    }
    if parts.is_empty() {
        "No tests".into()
    } else {
        parts.join(" · ")
    }
}

/// "850 ms", "2.41 s", "1 m 12 s", "1 h 4 m".
#[uniffi::export]
pub fn rb_run_format_duration(ms: f64) -> String {
    let ms = ms.clamp(0.0, DURATION_LIMIT_MS);
    if ms < 1000.0 {
        return format!("{} ms", ms.round() as i64);
    }
    if ms < 60_000.0 {
        return format!("{:.2} s", ms / 1000.0);
    }
    let total = (ms / 1000.0).round() as i64;
    if total < 3600 {
        return format!("{} m {} s", total / 60, total % 60);
    }
    format!("{} h {} m", total / 3600, (total % 3600) / 60)
}

#[uniffi::export]
pub fn rb_run_markdown_fallback(spec: RbRun) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    for run in &spec.runs {
        let display = run_entry_display(run);
        let mut head = Vec::new();
        if let Some(label) = &run.label {
            head.push(format!("**{label}**"));
        }
        head.extend(display.outcome_label);
        head.extend(display.duration_text);
        if !head.is_empty() {
            out.push(head.join(" · "));
        }
        out.push(fenced(&format!("$ {}", run.command), "sh"));
        if let Some(summary) = run.summary {
            out.push(rb_run_summary_text(summary));
        }
        if !run.failures.is_empty() {
            let lines: Vec<String> = run
                .failures
                .iter()
                .map(|f| {
                    let mut line = format!("- **{}**", f.name);
                    if let Some(message) = &f.message {
                        line += &format!(": {}", message.replace('\n', " "));
                    }
                    if let Some(location) = &f.location {
                        line += &format!(" (`{location}`)");
                    }
                    line
                })
                .collect();
            out.push(lines.join("\n"));
        }
        if let Some(output) = &run.output {
            out.push(fenced(output, "text"));
        }
    }
    out.join("\n\n")
}

// MARK: - changeset

/// A path split for the row: the directory with its trailing slash ("" at the root), dimmed,
/// and the file's name, emphasized.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbPathParts {
    pub directory: String,
    pub file_name: String,
}

#[uniffi::export]
pub fn rb_path_parts(path: String) -> RbPathParts {
    match path.rfind('/') {
        Some(slash) => RbPathParts {
            directory: path[..=slash].to_string(),
            file_name: path[slash + 1..].to_string(),
        },
        None => RbPathParts {
            directory: String::new(),
            file_name: path,
        },
    }
}

/// The changeset's totals, for the header and the bars' scale.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbChangesetSummary {
    pub total_additions: i64,
    pub total_deletions: i64,
    pub has_line_counts: bool,
    /// The most lines any one file changed, the scale for every row's bar.
    pub max_changed_lines: i64,
    /// "4 files · +334 −41", the counts left out when no file has them.
    pub text: String,
}

#[uniffi::export]
pub fn rb_changeset_summary(spec: RbChangeset) -> RbChangesetSummary {
    changeset_summary(&spec)
}

fn changeset_summary(spec: &RbChangeset) -> RbChangesetSummary {
    let total_additions = spec.files.iter().filter_map(|f| f.additions).sum();
    let total_deletions = spec.files.iter().filter_map(|f| f.deletions).sum();
    let has_line_counts = spec
        .files
        .iter()
        .any(|f| f.additions.is_some() || f.deletions.is_some());
    let max_changed_lines = spec
        .files
        .iter()
        .map(|f| f.additions.unwrap_or(0) + f.deletions.unwrap_or(0))
        .max()
        .unwrap_or(0);
    let n = spec.files.len();
    let mut text = format!("{n} {}", if n == 1 { "file" } else { "files" });
    if has_line_counts {
        text += &format!(" · +{total_additions} −{total_deletions}");
    }
    RbChangesetSummary {
        total_additions,
        total_deletions,
        has_line_counts,
        max_changed_lines,
        text,
    }
}

/// The badge letter.
#[uniffi::export]
pub fn rb_change_status_letter(status: RbChangeStatus) -> String {
    match status {
        RbChangeStatus::Added => "A",
        RbChangeStatus::Modified => "M",
        RbChangeStatus::Deleted => "D",
        RbChangeStatus::Renamed => "R",
    }
    .into()
}

#[uniffi::export]
pub fn rb_changeset_markdown_fallback(spec: RbChangeset) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    out.push(changeset_summary(&spec).text);
    let rows: Vec<String> = spec
        .files
        .iter()
        .map(|file| {
            let mut line = format!("- `{}` ", rb_change_status_letter(file.status));
            line += &match &file.from {
                Some(from) => format!("`{from}` → `{}`", file.path),
                None => format!("`{}`", file.path),
            };
            let mut counts = Vec::new();
            if let Some(a) = file.additions {
                counts.push(format!("+{a}"));
            }
            if let Some(d) = file.deletions {
                counts.push(format!("−{d}"));
            }
            if file.binary {
                counts.push("binary".into());
            }
            if !counts.is_empty() {
                line += &format!(" ({})", counts.join(" "));
            }
            if let Some(note) = &file.note {
                line += &format!(": {note}");
            }
            line
        })
        .collect();
    out.push(rows.join("\n"));
    out.join("\n\n")
}

// MARK: - stacktrace

/// How a frame row reads: `path:line` (or the path alone) and the function, else the file's name.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbStackFrameDisplay {
    pub location: Option<String>,
    pub display_name: String,
}

fn last_path_component(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() {
            String::new()
        } else {
            "/".into()
        };
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_string()
}

fn frame_display(frame: &RbStackFrame) -> RbStackFrameDisplay {
    let location = frame.file.as_ref().map(|file| match frame.line {
        Some(line) => format!("{file}:{line}"),
        None => file.clone(),
    });
    let display_name = match (&frame.function, &frame.file) {
        (Some(function), _) => function.clone(),
        (None, Some(file)) => last_path_component(file),
        (None, None) => "?".into(),
    };
    RbStackFrameDisplay {
        location,
        display_name,
    }
}

#[uniffi::export]
pub fn rb_stack_frame_display(frame: RbStackFrame) -> RbStackFrameDisplay {
    frame_display(&frame)
}

/// The frame to call out as the first in the person's code. Python prints the innermost call
/// last, so there it's the last in-app frame.
#[uniffi::export]
pub fn rb_stacktrace_highlighted_frame(spec: RbStacktrace) -> Option<i64> {
    highlighted_frame(&spec)
}

fn highlighted_frame(spec: &RbStacktrace) -> Option<i64> {
    let python = spec
        .language
        .as_deref()
        .is_some_and(|l| l.to_lowercase() == "python");
    let index = if python {
        spec.frames.iter().rposition(|f| f.in_app)
    } else {
        spec.frames.iter().position(|f| f.in_app)
    };
    index.map(|i| i as i64)
}

/// One row of the card's frame list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum RbStackRow {
    Frame {
        index: i64,
    },
    /// Library frames `start ..< start + count`, folded into one disclosure row.
    Folded {
        start: i64,
        count: i64,
    },
}

/// The frame list with each run of two or more consecutive library frames folded into one row,
/// unless `show_all` or the run (keyed by its first index) is in `expanded`. A trace with no
/// in-app frame folds nothing: hiding everything would leave nothing to read.
#[uniffi::export]
pub fn rb_stacktrace_rows(
    spec: RbStacktrace,
    show_all: bool,
    expanded: Vec<i64>,
) -> Vec<RbStackRow> {
    let frames = &spec.frames;
    let all = || {
        (0..frames.len())
            .map(|i| RbStackRow::Frame { index: i as i64 })
            .collect()
    };
    if show_all || !frames.iter().any(|f| f.in_app) {
        return all();
    }
    let mut rows = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        if frames[i].in_app {
            rows.push(RbStackRow::Frame { index: i as i64 });
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < frames.len() && !frames[end].in_app && frames[end].cause.is_none() {
            end += 1;
        }
        let count = end - i;
        if count >= 2 && !expanded.contains(&(i as i64)) {
            rows.push(RbStackRow::Folded {
                start: i as i64,
                count: count as i64,
            });
        } else {
            rows.extend((i..end).map(|j| RbStackRow::Frame { index: j as i64 }));
        }
        i = end;
    }
    rows
}

/// The trace as plain text, for Copy trace.
#[uniffi::export]
pub fn rb_stacktrace_plain_text(spec: RbStacktrace) -> String {
    let mut out = Vec::new();
    if let Some(error) = &spec.error {
        out.push(error.clone());
    }
    for frame in &spec.frames {
        if let Some(cause) = &frame.cause {
            out.push(cause.clone());
        }
        let d = frame_display(frame);
        let mut line = format!("    at {}", d.display_name);
        if let Some(location) = d.location {
            let column = frame.column.map(|c| format!(":{c}")).unwrap_or_default();
            line += &format!(" ({location}{column})");
        }
        out.push(line);
    }
    out.join("\n")
}

#[uniffi::export]
pub fn rb_stacktrace_markdown_fallback(spec: RbStacktrace) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    if let Some(error) = &spec.error {
        out.push(fenced(error, "text"));
    }
    let highlighted = highlighted_frame(&spec);
    let mut items = Vec::new();
    for (i, frame) in spec.frames.iter().enumerate() {
        if let Some(cause) = &frame.cause {
            items.push(format!("\n*{cause}*\n"));
        }
        let d = frame_display(frame);
        let mut line = format!("{}. `{}`", i + 1, d.display_name);
        if let Some(location) = d.location {
            line += &format!(" · `{location}`");
        }
        if Some(i as i64) == highlighted {
            line += " ← first frame in your code";
        } else if !frame.in_app {
            line += " (library)";
        }
        items.push(line);
    }
    out.push(items.join("\n"));
    out.join("\n\n")
}

// MARK: - logs

/// The filter key for lines without a level.
pub const LOGS_OTHER_KEY: &str = "other";

fn level_raw(level: RbLogLevel) -> &'static str {
    match level {
        RbLogLevel::Trace => "trace",
        RbLogLevel::Debug => "debug",
        RbLogLevel::Info => "info",
        RbLogLevel::Warn => "warn",
        RbLogLevel::Error => "error",
        RbLogLevel::Fatal => "fatal",
    }
}

fn line_key(line: &RbLogLine) -> &'static str {
    line.level.map(level_raw).unwrap_or(LOGS_OTHER_KEY)
}

/// One level chip.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbLogLevelCount {
    /// None for lines without a level.
    pub level: Option<RbLogLevel>,
    pub count: i64,
    /// The level filter's key: the level's name, or "other".
    pub key: String,
    /// The badge text: "WARN", or "OTHER".
    pub label: String,
}

/// Counts for the level chips, most severe first, only the levels that appear.
#[uniffi::export]
pub fn rb_logs_level_counts(spec: RbLogs) -> Vec<RbLogLevelCount> {
    level_counts(&spec)
}

fn level_counts(spec: &RbLogs) -> Vec<RbLogLevelCount> {
    let count = |key: &str| spec.lines.iter().filter(|l| line_key(l) == key).count() as i64;
    let mut out: Vec<RbLogLevelCount> = [
        RbLogLevel::Fatal,
        RbLogLevel::Error,
        RbLogLevel::Warn,
        RbLogLevel::Info,
        RbLogLevel::Debug,
        RbLogLevel::Trace,
    ]
    .into_iter()
    .filter_map(|level| {
        let n = count(level_raw(level));
        (n > 0).then(|| RbLogLevelCount {
            level: Some(level),
            count: n,
            key: level_raw(level).into(),
            label: level_raw(level).to_uppercase(),
        })
    })
    .collect();
    let other = count(LOGS_OTHER_KEY);
    if other > 0 {
        out.push(RbLogLevelCount {
            level: None,
            count: other,
            key: LOGS_OTHER_KEY.into(),
            label: "OTHER".into(),
        });
    }
    out
}

/// The badge text for a level: "WARN".
#[uniffi::export]
pub fn rb_log_level_label(level: RbLogLevel) -> String {
    level_raw(level).to_uppercase()
}

/// The level filter's key for a line: its level's name, or "other".
#[uniffi::export]
pub fn rb_log_line_filter_key(line: RbLogLine) -> String {
    line_key(&line).into()
}

/// The indices of the lines to show: not in a hidden level, and containing `query`
/// (case-insensitively) in the message, source or time when it isn't blank.
#[uniffi::export]
pub fn rb_logs_visible_indices(spec: RbLogs, hidden: Vec<String>, query: String) -> Vec<i64> {
    let q = query.trim().to_lowercase();
    let contains = |s: &str| s.to_lowercase().contains(&q);
    spec.lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            if hidden.iter().any(|h| h == line_key(line)) {
                return false;
            }
            q.is_empty()
                || contains(&line.message)
                || line.source.as_deref().is_some_and(contains)
                || line.time.as_deref().is_some_and(contains)
        })
        .map(|(i, _)| i as i64)
        .collect()
}

/// The lines back as text, for Copy.
#[uniffi::export]
pub fn rb_logs_plain_text(spec: RbLogs, indices: Vec<i64>) -> String {
    logs_plain_text(&spec, indices.into_iter().map(|i| i as usize))
}

fn logs_plain_text(spec: &RbLogs, indices: impl Iterator<Item = usize>) -> String {
    indices
        .filter_map(|i| spec.lines.get(i))
        .map(|line| {
            [
                line.time.clone(),
                line.level.map(rb_log_level_label),
                line.source.as_ref().map(|s| format!("[{s}]")),
                Some(line.message.clone()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[uniffi::export]
pub fn rb_logs_markdown_fallback(spec: RbLogs) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    out.push(
        level_counts(&spec)
            .iter()
            .map(|c| format!("{} {}", c.count, c.label.to_lowercase()))
            .collect::<Vec<_>>()
            .join(" · "),
    );
    out.push(fenced(&logs_plain_text(&spec, 0..spec.lines.len()), "text"));
    out.join("\n\n")
}

// MARK: - code-tour

/// "line 30" or "lines 27–29".
#[uniffi::export]
pub fn rb_code_tour_step_range_text(step: RbCodeTourStep) -> String {
    range_text(&step)
}

fn range_text(step: &RbCodeTourStep) -> String {
    if step.first_line == step.last_line {
        format!("line {}", step.first_line)
    } else {
        format!("lines {}–{}", step.first_line, step.last_line)
    }
}

/// "Step 2 of 3 · lines 27–29", "" for an index past the steps.
#[uniffi::export]
pub fn rb_code_tour_step_caption(spec: RbCodeTour, index: i64) -> String {
    let Some(step) = usize::try_from(index).ok().and_then(|i| spec.steps.get(i)) else {
        return String::new();
    };
    format!(
        "Step {} of {} · {}",
        index + 1,
        spec.steps.len(),
        range_text(step)
    )
}

#[uniffi::export]
pub fn rb_code_tour_markdown_fallback(spec: RbCodeTour) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    let header: Vec<String> = [
        spec.file.as_ref().map(|f| format!("`{f}`")),
        spec.language.clone(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !header.is_empty() {
        out.push(header.join(" · "));
    }
    // Numbered so the steps' line references read without the card.
    let numbered: Vec<String> = text::lines(&spec.code)
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{:4}  {line}", spec.start_line + i as i64))
        .collect();
    out.push(fenced(&numbered.join("\n"), "text"));
    out.push(
        spec.steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let range = range_text(step);
                let mut chars = range.chars();
                let capitalized: String = chars
                    .next()
                    .map(|c| c.to_uppercase().chain(chars).collect())
                    .unwrap_or_default();
                format!("{}. **{capitalized}**: {}", i + 1, step.note)
            })
            .collect::<Vec<_>>()
            .join("\n"),
    );
    out.join("\n\n")
}

// MARK: - cron

/// How a field's values read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    All,
    Single(i64),
    Range(i64, i64),
    /// `start, start + step, … end`; `full_cycle` when it runs the whole field (`*/15`).
    Step {
        start: i64,
        step: i64,
        end: i64,
        full_cycle: bool,
    },
    List,
}

fn shape(values: &[i64], lo: i64, hi: i64) -> Shape {
    let (Some(&first), Some(&last)) = (values.first(), values.last()) else {
        return Shape::List;
    };
    let n = values.len() as i64;
    if n == hi - lo + 1 {
        return Shape::All;
    }
    if n == 1 {
        return Shape::Single(first);
    }
    if last - first == n - 1 {
        return Shape::Range(first, last);
    }
    let step = values[1] - values[0];
    if n >= 3 && step > 1 && values.windows(2).all(|w| w[1] - w[0] == step) {
        let full_cycle = first < lo + step && last + step > hi;
        return Shape::Step {
            start: first,
            step,
            end: last,
            full_cycle,
        };
    }
    Shape::List
}

fn time(h: i64, m: i64) -> String {
    format!("{h:02}:{m:02}")
}

fn ordinal(n: i64) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn weekday_name(d: i64) -> String {
    WEEKDAYS[d.rem_euclid(7) as usize].into()
}

fn month_name(m: i64) -> String {
    MONTHS[(m - 1).rem_euclid(12) as usize].into()
}

fn numbers(values: &[i64]) -> Vec<String> {
    values.iter().map(i64::to_string).collect()
}

struct CronWords<'a>(&'a RbCronSchedule);

impl CronWords<'_> {
    fn description(&self) -> String {
        let s = self.0;
        if s.is_reboot {
            return "At startup".into();
        }
        let (mut text, is_fixed) = self.time_description();
        let month_shape = shape(&s.months, 1, 12);
        // With both day fields written without `*`, either one matching is enough, so one that
        // covers its whole range (`1-31`, `0-6`) means every day.
        let every_day = !s.dom_star
            && !s.dow_star
            && (s.days_of_month.len() == 31 || s.days_of_week.len() == 7);
        let dom_restricted = !every_day && s.days_of_month.len() < 31;
        let dow_restricted = !every_day && s.days_of_week.len() < 7;
        let mut month_done = false;
        if dom_restricted && dow_restricted {
            let link = if !s.dom_star && !s.dow_star {
                " or "
            } else {
                ", only "
            };
            text += &format!(" on {}{link}{}", self.dom_phrase(), self.dow_phrase(true));
        } else if dom_restricted {
            let months = if month_shape == Shape::All {
                "every month".to_string()
            } else {
                self.month_phrase(&month_shape)
            };
            text += &format!(" on {} of {months}", self.dom_phrase());
            month_done = true;
        } else if dow_restricted {
            match shape(&s.days_of_week, 0, 6) {
                Shape::Range(a, b) if b - a >= 2 => {
                    text += &format!(", {} through {}", weekday_name(a), weekday_name(b));
                }
                _ => text += &format!(" {}", self.dow_phrase(true)),
            }
        } else if is_fixed {
            text += " every day";
        }
        if !month_done && month_shape != Shape::All {
            if let Shape::Range(a, b) = month_shape {
                text += &format!(" from {} through {}", month_name(a), month_name(b));
            } else {
                text += &format!(" in {}", self.month_phrase(&month_shape));
            }
        }
        text
    }

    /// The time of day, and whether it names fixed times (so "every day" reads after it).
    fn time_description(&self) -> (String, bool) {
        let s = self.0;
        let m = shape(&s.minutes, 0, 59);
        let h = shape(&s.hours, 0, 23);
        // A handful of times reads best listed, unless the minutes repeat all hour (`*/10`).
        let repeats_all_hour = matches!(
            m,
            Shape::Step {
                full_cycle: true,
                ..
            }
        );
        if m != Shape::All
            && h != Shape::All
            && !repeats_all_hour
            && s.minutes.len() * s.hours.len() <= 6
        {
            let times: Vec<String> = s
                .hours
                .iter()
                .flat_map(|&hh| s.minutes.iter().map(move |&mm| time(hh, mm)))
                .collect();
            return (format!("At {}", list(&times)), true);
        }
        match m {
            Shape::All => (format!("Every minute{}", self.hour_qualifier(&h)), false),
            Shape::Step {
                start,
                step,
                full_cycle: true,
                ..
            } => {
                let base = if start == 0 {
                    format!("Every {step} minutes")
                } else {
                    format!("Every {step} minutes from minute {start}")
                };
                (base + &self.hour_qualifier(&h), false)
            }
            Shape::Single(mm) => match h {
                Shape::All => (
                    if mm == 0 {
                        "Every hour".into()
                    } else {
                        format!("At {mm} minutes past every hour")
                    },
                    false,
                ),
                Shape::Range(a, b) => (
                    format!("Every hour from {} to {}", time(a, mm), time(b, mm)),
                    false,
                ),
                Shape::Step {
                    start,
                    step,
                    end,
                    full_cycle,
                } => {
                    if full_cycle {
                        let starting = if start == 0 && mm == 0 {
                            String::new()
                        } else {
                            format!(", starting at {}", time(start, mm))
                        };
                        (format!("Every {step} hours{starting}"), false)
                    } else {
                        (
                            format!(
                                "Every {step} hours from {} to {}",
                                time(start, mm),
                                time(end, mm)
                            ),
                            false,
                        )
                    }
                }
                _ => {
                    let times: Vec<String> = s.hours.iter().map(|&hh| time(hh, mm)).collect();
                    (format!("At {}", list(&times)), true)
                }
            },
            _ => {
                let qualifier = if h == Shape::All {
                    " past every hour".to_string()
                } else {
                    self.hour_qualifier(&h)
                };
                (format!("At {}{qualifier}", self.minute_phrase(&m)), false)
            }
        }
    }

    fn minute_phrase(&self, shape: &Shape) -> String {
        let minutes = &self.0.minutes;
        match *shape {
            Shape::Range(a, b) => format!("minutes {a} through {b}"),
            Shape::Step {
                start, step, end, ..
            } => format!("every {step} minutes from minute {start} through {end}"),
            _ => format!(
                "{}{}",
                if minutes.len() == 1 {
                    "minute "
                } else {
                    "minutes "
                },
                list(&numbers(minutes))
            ),
        }
    }

    fn hour_qualifier(&self, shape: &Shape) -> String {
        match *shape {
            Shape::All => String::new(),
            Shape::Single(h) => format!(" from {} to {}", time(h, 0), time(h, 59)),
            Shape::Range(a, b) => format!(" from {} to {}", time(a, 0), time(b, 59)),
            Shape::Step {
                start: 0,
                step,
                full_cycle: true,
                ..
            } => format!(" during every {} hour", ordinal(step)),
            _ => {
                let hours: Vec<String> = self.0.hours.iter().map(|&h| time(h, 0)).collect();
                format!(" during the {} hours", list(&hours))
            }
        }
    }

    fn dom_phrase(&self) -> String {
        let days = &self.0.days_of_month;
        match shape(days, 1, 31) {
            Shape::Single(d) => format!("day {d}"),
            Shape::Range(a, b) => format!("days {a} through {b}"),
            Shape::Step {
                start, step, end, ..
            } => format!("every {} day from day {start} through {end}", ordinal(step)),
            _ => format!("days {}", list(&numbers(days))),
        }
    }

    fn dow_phrase(&self, leading_on: bool) -> String {
        let days = &self.0.days_of_week;
        if let Shape::Range(a, b) = shape(days, 0, 6)
            && b - a >= 2
        {
            return format!("{} through {}", weekday_name(a), weekday_name(b));
        }
        let names: Vec<String> = days.iter().map(|&d| weekday_name(d)).collect();
        format!("{}{}", if leading_on { "on " } else { "" }, list(&names))
    }

    fn month_phrase(&self, shape: &Shape) -> String {
        if let Shape::Range(a, b) = *shape {
            return format!("{} through {}", month_name(a), month_name(b));
        }
        let names: Vec<String> = self.0.months.iter().map(|&m| month_name(m)).collect();
        list(&names)
    }
}

/// The schedule in plain English: "At 03:00 every day", "Every 15 minutes from 09:00 to 17:59,
/// Monday through Friday". Correct first; it falls back to listing values rather than guess at a
/// nicer phrase.
#[uniffi::export]
pub fn rb_cron_description(schedule: RbCronSchedule) -> String {
    CronWords(&schedule).description()
}

/// "in 12 min", "in 3 h", "in 2 d", for a run `seconds` from now.
#[uniffi::export]
pub fn rb_cron_relative_text(seconds: f64) -> String {
    if seconds < 60.0 {
        return "in under a minute".into();
    }
    let minutes = (seconds / 60.0).ceil() as i64;
    if minutes < 60 {
        return format!("in {minutes} min");
    }
    let hours = (seconds / 3600.0).round() as i64;
    if hours < 24 {
        return format!("in {hours} h");
    }
    let days = (seconds / 86_400.0).round() as i64;
    if days < 45 {
        return format!("in {days} d");
    }
    format!("in {} mo", (days as f64 / 30.44).round() as i64)
}

#[uniffi::export]
pub fn rb_cron_markdown_fallback(spec: RbCron) -> String {
    let mut out = Vec::new();
    if let Some(title) = &spec.title {
        out.push(format!("**{title}**"));
    }
    if let Some(tz) = &spec.timezone {
        out.push(format!("Times in {tz}."));
    }
    let entries: Vec<String> = spec
        .entries
        .iter()
        .map(|entry| {
            let mut line = "- ".to_string();
            if let Some(label) = &entry.label {
                line += &format!("**{label}**: ");
            }
            line += &format!("`{}`", entry.schedule);
            if let Some(parsed) = &entry.parsed {
                line += &format!(": {}", CronWords(parsed).description());
            }
            if let Some(error) = &entry.error {
                line += &format!(" ({error})");
            }
            if let Some(command) = &entry.command {
                line += &format!("\n  `{command}`");
            }
            line
        })
        .collect();
    out.push(entries.join("\n"));
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::super::changeset::parse_rb_changeset;
    use super::super::code_tour::parse_rb_code_tour;
    use super::super::cron::{parse_rb_cron, parse_rb_cron_schedule};
    use super::super::logs::parse_rb_logs;
    use super::super::run::parse_rb_run;
    use super::super::stacktrace::parse_rb_stacktrace;
    use super::*;

    fn describe(s: &str) -> String {
        rb_cron_description(parse_rb_cron_schedule(s.into()).expect("valid schedule"))
    }

    #[test]
    fn cron_descriptions_read_in_plain_english() {
        assert_eq!(describe("0 3 * * *"), "At 03:00 every day");
        assert_eq!(describe("@reboot"), "At startup");
        assert_eq!(describe("* * * * *"), "Every minute");
        assert_eq!(
            describe("*/15 9-17 * * 1-5"),
            "Every 15 minutes from 09:00 to 17:59, Monday through Friday"
        );
        assert_eq!(describe("0 * * * *"), "Every hour");
        assert_eq!(describe("30 * * * *"), "At 30 minutes past every hour");
        assert_eq!(
            describe("0 */6 * * *"),
            "At 00:00, 06:00, 12:00 and 18:00 every day"
        );
        assert_eq!(describe("0 0 1 * *"), "At 00:00 on day 1 of every month");
        assert_eq!(describe("0 9 * * 1,3"), "At 09:00 on Monday and Wednesday");
        assert_eq!(describe("0 9 1 * 1"), "At 09:00 on day 1 or on Monday");
        assert_eq!(
            describe("0 12 * 6-8 *"),
            "At 12:00 every day from June through August"
        );
        assert_eq!(
            describe("5,10 1,2 * * *"),
            "At 01:05, 01:10, 02:05 and 02:10 every day"
        );
        assert_eq!(describe("0 */2 * * *"), "Every 2 hours");
        assert_eq!(
            describe("*/5 */3 * * *"),
            "Every 5 minutes during every 3rd hour"
        );
    }

    #[test]
    fn cron_relative_text_scales_its_unit() {
        assert_eq!(rb_cron_relative_text(30.0), "in under a minute");
        assert_eq!(rb_cron_relative_text(61.0), "in 2 min");
        assert_eq!(rb_cron_relative_text(3.0 * 3600.0), "in 3 h");
        assert_eq!(rb_cron_relative_text(2.0 * 86_400.0), "in 2 d");
        assert_eq!(rb_cron_relative_text(90.0 * 86_400.0), "in 3 mo");
    }

    #[test]
    fn cron_fallback_lists_entries_with_descriptions() {
        let spec = parse_rb_cron(
            r#"{"title":"Jobs","timezone":"UTC","entries":[{"schedule":"0 3 * * *","label":"Backup","command":"backup.sh"}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            rb_cron_markdown_fallback(spec),
            "**Jobs**\n\nTimes in UTC.\n\n- **Backup**: `0 3 * * *`: At 03:00 every day\n  `backup.sh`"
        );
    }

    #[test]
    fn run_display_and_fallback() {
        let spec = parse_rb_run(
            r#"{"title":"Repro","runs":[{"label":"Before","command":"go test ./...","exitCode":1,"durationMs":2410,"summary":{"passed":14,"failed":1},"output":"a\nb"}]}"#.into(),
        )
        .unwrap();
        let d = rb_run_entry_display(spec.runs[0].clone());
        assert_eq!(d.outcome, Some(RbRunOutcome::Failed));
        assert_eq!(d.outcome_label.as_deref(), Some("exit 1"));
        assert_eq!(d.output_line_count, 2);
        assert_eq!(d.duration_text.as_deref(), Some("2.41 s"));
        assert_eq!(
            rb_run_markdown_fallback(spec),
            "**Repro**\n\n**Before** · exit 1 · 2.41 s\n\n```sh\n$ go test ./...\n```\n\n14 passed · 1 failed\n\n```text\na\nb\n```"
        );
        assert_eq!(rb_run_summary_text(RbRunSummary::default()), "No tests");
        assert_eq!(rb_run_format_duration(850.0), "850 ms");
        assert_eq!(rb_run_format_duration(72_000.0), "1 m 12 s");
        assert_eq!(rb_run_format_duration(3_840_000.0), "1 h 4 m");
    }

    #[test]
    fn fences_outgrow_backticks_inside() {
        assert_eq!(fenced("a ```` b", "text"), "`````text\na ```` b\n`````");
    }

    #[test]
    fn changeset_summary_and_fallback() {
        let spec = parse_rb_changeset(
            r#"{"files":[{"path":"src/a.rs","status":"modified","additions":3,"deletions":1},{"path":"b.md","status":"added"}]}"#.into(),
        )
        .unwrap();
        let s = rb_changeset_summary(spec.clone());
        assert_eq!(s.text, "2 files · +3 −1");
        assert_eq!(s.max_changed_lines, 4);
        assert_eq!(
            rb_changeset_markdown_fallback(spec),
            "2 files · +3 −1\n\n- `M` `src/a.rs` (+3 −1)\n- `A` `b.md`"
        );
        assert_eq!(
            rb_path_parts("src/a.rs".into()),
            RbPathParts {
                directory: "src/".into(),
                file_name: "a.rs".into()
            }
        );
        assert_eq!(rb_path_parts("a.rs".into()).directory, "");
    }

    #[test]
    fn stacktrace_folds_library_runs_and_highlights_app_frames() {
        let spec = parse_rb_stacktrace(
            r#"{"error":"boom","frames":[{"function":"main","file":"src/main.rs","line":3,"in_app":true},{"function":"lib1","in_app":false},{"function":"lib2","in_app":false},{"file":"/x/y/z.rs","in_app":false}]}"#.into(),
        )
        .unwrap();
        assert_eq!(rb_stacktrace_highlighted_frame(spec.clone()), Some(0));
        assert_eq!(
            rb_stacktrace_rows(spec.clone(), false, vec![]),
            vec![
                RbStackRow::Frame { index: 0 },
                RbStackRow::Folded { start: 1, count: 3 }
            ]
        );
        assert_eq!(rb_stacktrace_rows(spec.clone(), false, vec![1]).len(), 4);
        assert_eq!(
            rb_stack_frame_display(spec.frames[3].clone()).display_name,
            "z.rs"
        );
        assert_eq!(
            rb_stacktrace_plain_text(spec.clone()),
            "boom\n    at main (src/main.rs:3)\n    at lib1\n    at lib2\n    at z.rs (/x/y/z.rs)"
        );
        assert!(rb_stacktrace_markdown_fallback(spec).contains(
            "1. `main` · `src/main.rs:3` ← first frame in your code\n2. `lib1` (library)"
        ));
    }

    #[test]
    fn logs_counts_filter_and_copy() {
        let spec = parse_rb_logs(
            "2024-01-01 12:00:00 ERROR [db] connection lost\n2024-01-01 12:00:01 INFO ready\nplain line".into(),
        )
        .unwrap();
        let counts = rb_logs_level_counts(spec.clone());
        let keys: Vec<&str> = counts.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["error", "info", "other"]);
        assert_eq!(
            rb_logs_visible_indices(spec.clone(), vec!["info".into()], String::new()),
            vec![0, 2]
        );
        assert_eq!(
            rb_logs_visible_indices(spec.clone(), vec![], "CONNECTION".into()),
            vec![0]
        );
        assert!(rb_logs_markdown_fallback(spec).starts_with("1 error · 1 info · 1 other"));
    }

    #[test]
    fn code_tour_captions_and_fallback() {
        let spec = parse_rb_code_tour(
            r#"{"file":"a.rs","code":"fn a() {}\nfn b() {}","startLine":10,"steps":[{"lines":[10,11],"note":"Both."},{"line":11,"note":"B."}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            rb_code_tour_step_caption(spec.clone(), 0),
            "Step 1 of 2 · lines 10–11"
        );
        assert_eq!(rb_code_tour_step_caption(spec.clone(), 5), "");
        assert_eq!(
            rb_code_tour_markdown_fallback(spec),
            "`a.rs`\n\n```text\n  10  fn a() {}\n  11  fn b() {}\n```\n\n1. **Lines 10–11**: Both.\n2. **Line 11**: B."
        );
    }
}
