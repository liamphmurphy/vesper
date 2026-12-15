//! What the engineering cards derive from a parsed block: summaries, folding, totals, labels and
//! the plain-markdown fallback, so the shells only draw. The cron schedule's next runs need the
//! zone database and stay with the shell.

use std::collections::HashMap;

use super::changeset::{RbChangeStatus, RbChangeset, RbChangesetFile};
use super::code_tour::{RbCodeTour, RbCodeTourStep};
use super::cron::{RbCron, RbCronEntry};
use super::flame::{RbFlame, RbFlameNode};
use super::logs::{RbLogLevel, RbLogLine, RbLogs};
use super::run::{RbRun, RbRunEntry, RbRunSummary};
use super::stacktrace::{RbStackFrame, RbStacktrace};
use super::text::{self, DURATION_LIMIT_MS, count, fenced};
use crate::numbers::grouped;

// MARK: - run

/// Whether a run passed, from its exit code or, without one, its test counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbRunOutcome {
    Passed,
    Failed,
}

#[uniffi::export]
impl RbRunSummary {
    pub fn total(&self) -> i64 {
        self.passed + self.failed + self.skipped
    }

    /// "14 passed · 1 failed · 2 skipped", naming only the counts that aren't zero.
    pub fn text(&self) -> String {
        let parts: Vec<String> = [
            (self.passed, "passed"),
            (self.failed, "failed"),
            (self.skipped, "skipped"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"))
        .collect();
        if parts.is_empty() {
            "No tests".into()
        } else {
            parts.join(" · ")
        }
    }
}

#[uniffi::export]
impl RbRunEntry {
    pub fn outcome(&self) -> Option<RbRunOutcome> {
        if let Some(code) = self.exit_code {
            return Some(if code == 0 {
                RbRunOutcome::Passed
            } else {
                RbRunOutcome::Failed
            });
        }
        let summary = self.summary.filter(|s| s.total() > 0)?;
        Some(if summary.failed > 0 {
            RbRunOutcome::Failed
        } else {
            RbRunOutcome::Passed
        })
    }

    /// The pill text: "exit 1", or "failed"/"passed" when only the counts are known.
    pub fn outcome_label(&self) -> Option<String> {
        if let Some(code) = self.exit_code {
            return Some(format!("exit {code}"));
        }
        self.outcome().map(|o| match o {
            RbRunOutcome::Passed => "passed".into(),
            RbRunOutcome::Failed => "failed".into(),
        })
    }

    pub fn output_line_count(&self) -> i64 {
        match &self.output {
            Some(output) if !output.is_empty() => text::lines(output).len() as i64,
            _ => 0,
        }
    }

    pub fn duration_text(&self) -> Option<String> {
        self.duration_ms.map(rb_format_duration)
    }
}

/// "850 ms", "2.41 s", "1 m 12 s", "1 h 4 m".
#[uniffi::export]
pub fn rb_format_duration(ms: f64) -> String {
    // Parsing drops what's out of range; clamping here too keeps the integer conversion below
    // sane for a value set in code. `f64::max` takes 0 for NaN, as Swift's `max(0, ms)` does,
    // where `clamp` would keep the NaN.
    #[allow(clippy::manual_clamp)]
    let ms = ms.max(0.0).min(DURATION_LIMIT_MS);
    if ms < 1000.0 {
        return format!("{} ms", ms.round() as i64);
    }
    if ms < 60_000.0 {
        return format!("{:.2} s", ms / 1000.0);
    }
    let total_seconds = (ms / 1000.0).round() as i64;
    if total_seconds < 3600 {
        return format!("{} m {} s", total_seconds / 60, total_seconds % 60);
    }
    format!(
        "{} h {} m",
        total_seconds / 3600,
        (total_seconds % 3600) / 60
    )
}

impl RbRun {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        for run in &self.runs {
            let mut head = Vec::new();
            if let Some(label) = &run.label {
                head.push(format!("**{label}**"));
            }
            head.extend(run.outcome_label());
            head.extend(run.duration_text());
            if !head.is_empty() {
                out.push(head.join(" · "));
            }
            out.push(fenced(&format!("$ {}", run.command), "sh"));
            if let Some(summary) = &run.summary {
                out.push(summary.text());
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
}

// MARK: - changeset

#[uniffi::export]
impl RbChangeStatus {
    pub fn wire_name(&self) -> String {
        match self {
            RbChangeStatus::Added => "added",
            RbChangeStatus::Modified => "modified",
            RbChangeStatus::Deleted => "deleted",
            RbChangeStatus::Renamed => "renamed",
        }
        .into()
    }

    /// The badge letter.
    pub fn letter(&self) -> String {
        match self {
            RbChangeStatus::Added => "A",
            RbChangeStatus::Modified => "M",
            RbChangeStatus::Deleted => "D",
            RbChangeStatus::Renamed => "R",
        }
        .into()
    }
}

#[uniffi::export]
impl RbChangesetFile {
    /// The directory part with its trailing slash ("" at the root), dimmed in the card.
    pub fn directory(&self) -> String {
        match self.path.rfind('/') {
            Some(slash) => self.path[..=slash].to_string(),
            None => String::new(),
        }
    }

    /// The file's name, emphasized in the card.
    pub fn file_name(&self) -> String {
        match self.path.rfind('/') {
            Some(slash) => self.path[slash + 1..].to_string(),
            None => self.path.clone(),
        }
    }

    pub fn changed_lines(&self) -> i64 {
        self.additions.unwrap_or(0) + self.deletions.unwrap_or(0)
    }
}

#[uniffi::export]
impl RbChangeset {
    pub fn total_additions(&self) -> i64 {
        self.files.iter().map(|f| f.additions.unwrap_or(0)).sum()
    }

    pub fn total_deletions(&self) -> i64 {
        self.files.iter().map(|f| f.deletions.unwrap_or(0)).sum()
    }

    pub fn has_line_counts(&self) -> bool {
        self.files
            .iter()
            .any(|f| f.additions.is_some() || f.deletions.is_some())
    }

    /// The most lines any one file changed, the scale for every row's bar.
    pub fn max_changed_lines(&self) -> i64 {
        self.files
            .iter()
            .map(RbChangesetFile::changed_lines)
            .max()
            .unwrap_or(0)
    }

    /// "4 files · +334 −41", the counts left out when no file has them.
    pub fn summary_text(&self) -> String {
        let mut text = count(self.files.len(), "file");
        if self.has_line_counts() {
            text += &format!(" · +{} −{}", self.total_additions(), self.total_deletions());
        }
        text
    }
}

impl RbChangeset {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        out.push(self.summary_text());
        let lines: Vec<String> = self
            .files
            .iter()
            .map(|file| {
                let mut line = format!("- `{}` ", file.status.letter());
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
        out.push(lines.join("\n"));
        out.join("\n\n")
    }
}

// MARK: - stacktrace

/// One row of the stack trace card's frame list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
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

#[uniffi::export]
impl RbStackFrame {
    /// `path:line`, or the path alone.
    pub fn location(&self) -> Option<String> {
        let file = self.file.as_ref()?;
        Some(match self.line {
            Some(line) => format!("{file}:{line}"),
            None => file.clone(),
        })
    }

    /// The function, or the file's name when the trace didn't name one.
    pub fn display_name(&self) -> String {
        if let Some(function) = &self.function {
            return function.clone();
        }
        match &self.file {
            Some(file) => last_path_component(file),
            None => "?".into(),
        }
    }
}

/// Foundation's `lastPathComponent`: trailing slashes ignored, "/" for the root itself.
fn last_path_component(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() { "" } else { "/" }.into();
    }
    match trimmed.rfind('/') {
        Some(slash) => trimmed[slash + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

#[uniffi::export]
impl RbStacktrace {
    /// The frame to call out as the first in the person's code. Python prints the innermost
    /// call last, so there it's the last in-app frame.
    pub fn highlighted_frame_index(&self) -> Option<i64> {
        let index = if self
            .language
            .as_deref()
            .is_some_and(|l| l.to_lowercase() == "python")
        {
            self.frames.iter().rposition(|f| f.in_app)
        } else {
            self.frames.iter().position(|f| f.in_app)
        };
        index.map(|i| i as i64)
    }

    /// The frame list with each run of two or more consecutive library frames folded into one
    /// row, unless `show_all` or the run (keyed by its first index) is in `expanded`. A trace with
    /// no in-app frame folds nothing: hiding everything would leave nothing to read.
    #[uniffi::method(default(expanded = []))]
    pub fn rows(&self, show_all: bool, expanded: Vec<i64>) -> Vec<RbStackRow> {
        let frame = |i: usize| RbStackRow::Frame { index: i as i64 };
        if show_all || !self.frames.iter().any(|f| f.in_app) {
            return (0..self.frames.len()).map(frame).collect();
        }
        let mut rows = Vec::new();
        let mut i = 0;
        while i < self.frames.len() {
            if self.frames[i].in_app {
                rows.push(frame(i));
                i += 1;
                continue;
            }
            let mut end = i + 1;
            while end < self.frames.len()
                && !self.frames[end].in_app
                && self.frames[end].cause.is_none()
            {
                end += 1;
            }
            let run = end - i;
            if run >= 2 && !expanded.contains(&(i as i64)) {
                rows.push(RbStackRow::Folded {
                    start: i as i64,
                    count: run as i64,
                });
            } else {
                rows.extend((i..end).map(frame));
            }
            i = end;
        }
        rows
    }

    /// The trace as plain text, for Copy trace.
    pub fn plain_text(&self) -> String {
        let mut out = Vec::new();
        if let Some(error) = &self.error {
            out.push(error.clone());
        }
        for frame in &self.frames {
            if let Some(cause) = &frame.cause {
                out.push(cause.clone());
            }
            let mut line = format!("    at {}", frame.display_name());
            if let Some(location) = frame.location() {
                let column = frame.column.map(|c| format!(":{c}")).unwrap_or_default();
                line += &format!(" ({location}{column})");
            }
            out.push(line);
        }
        out.join("\n")
    }
}

impl RbStacktrace {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        if let Some(error) = &self.error {
            out.push(fenced(error, "text"));
        }
        let highlighted = self.highlighted_frame_index();
        let mut list = Vec::new();
        for (i, frame) in self.frames.iter().enumerate() {
            if let Some(cause) = &frame.cause {
                list.push(format!("\n*{cause}*\n"));
            }
            let mut line = format!("{}. `{}`", i + 1, frame.display_name());
            if let Some(location) = frame.location() {
                line += &format!(" · `{location}`");
            }
            if highlighted == Some(i as i64) {
                line += " ← first frame in your code";
            } else if !frame.in_app {
                line += " (library)";
            }
            list.push(line);
        }
        out.push(list.join("\n"));
        out.join("\n\n")
    }
}

// MARK: - flame

/// Where a flame node sits in the chart: `x` and `width` as fractions of the chart's width.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlamePlacement {
    pub id: i64,
    pub depth: i64,
    pub x: f64,
    pub width: f64,
}

/// A name's total self value across the tree.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameSelfTime {
    pub name: String,
    pub value: f64,
}

#[uniffi::export]
impl RbFlame {
    pub fn max_depth(&self) -> i64 {
        self.nodes.iter().map(|n| n.depth).max().unwrap_or(0)
    }

    pub fn total(&self) -> f64 {
        self.root.value
    }

    /// The node to zoom into, falling back to the root for an id that doesn't exist or is empty.
    pub fn zoom_target(&self, id: i64) -> RbFlameNode {
        self.zoom_node(id).clone()
    }

    /// Where each visible node sits when zoomed into `zoom`: its ancestors span the full width,
    /// its descendants scale to it, everything else is hidden. Nodes narrower than `min_width`
    /// (a fraction of the chart) are left out so a big profile stays cheap to draw.
    #[uniffi::method(default(min_width = 0.0))]
    pub fn placements(&self, zoom: i64, min_width: f64) -> Vec<RbFlamePlacement> {
        let z = self.zoom_node(zoom);
        let mut out = Vec::new();
        let mut ancestor = z.parent;
        while let Some(a) = ancestor {
            let node = &self.nodes[a as usize];
            out.push(RbFlamePlacement {
                id: a,
                depth: node.depth,
                x: 0.0,
                width: 1.0,
            });
            ancestor = node.parent;
        }
        for node in &self.nodes[z.id as usize..z.subtree_end as usize] {
            let width = node.value / z.value;
            if !(width > 0.0 && width >= min_width) {
                continue;
            }
            out.push(RbFlamePlacement {
                id: node.id,
                depth: node.depth,
                x: (node.start - z.start) / z.value,
                width,
            });
        }
        out
    }

    /// Root to the zoomed node, for the breadcrumb.
    pub fn breadcrumb(&self, zoom: i64) -> Vec<RbFlameNode> {
        let mut path = Vec::new();
        let mut current = Some(self.zoom_node(zoom).id);
        while let Some(id) = current {
            let node = &self.nodes[id as usize];
            path.insert(0, node.clone());
            current = node.parent;
        }
        path
    }

    /// The names that spend the most themselves, summed across the tree.
    #[uniffi::method(default(limit = 5))]
    pub fn top_self_time(&self, limit: i64) -> Vec<RbFlameSelfTime> {
        let mut totals: HashMap<&str, f64> = HashMap::new();
        let mut order: Vec<&str> = Vec::new();
        for node in self.nodes.iter().filter(|n| n.self_value > 0.0) {
            let total = totals.entry(node.name.as_str()).or_insert_with(|| {
                order.push(node.name.as_str());
                0.0
            });
            *total += node.self_value;
        }
        let mut out: Vec<RbFlameSelfTime> = order
            .into_iter()
            .map(|name| RbFlameSelfTime {
                name: name.to_string(),
                value: totals[name],
            })
            .collect();
        out.sort_by(|a, b| b.value.total_cmp(&a.value));
        out.truncate(limit.max(0) as usize);
        out
    }

    /// "40 ms", "1,250 samples".
    pub fn format_value(&self, value: f64) -> String {
        let number = grouped(value, 2);
        match &self.unit {
            Some(unit) => format!("{number} {unit}"),
            None => number,
        }
    }

    /// "33.3%" of the whole profile.
    pub fn percent_text(&self, value: f64) -> String {
        let total = self.total();
        if total <= 0.0 {
            return "0%".into();
        }
        let pct = value / total * 100.0;
        if pct >= 10.0 || pct == 0.0 {
            format!("{pct:.0}%")
        } else {
            format!("{pct:.1}%")
        }
    }
}

impl RbFlame {
    fn zoom_node(&self, id: i64) -> &RbFlameNode {
        match usize::try_from(id).ok().and_then(|i| self.nodes.get(i)) {
            Some(node) if node.value > 0.0 => node,
            _ => &self.nodes[0],
        }
    }

    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        let mut tree = Vec::new();
        self.fallback_tree(&self.root, 0, &mut tree);
        out.push(tree.join("\n"));
        let top = self.top_self_time(5);
        if !top.is_empty() {
            let names: Vec<String> = top
                .iter()
                .map(|t| format!("`{}` {}", t.name, self.format_value(t.value)))
                .collect();
            out.push(format!("Top self time: {}", names.join(", ")));
        }
        out.join("\n\n")
    }

    fn fallback_tree(
        &self,
        frame: &super::flame::RbFlameFrame,
        depth: usize,
        tree: &mut Vec<String>,
    ) {
        if depth >= 12 {
            return;
        }
        tree.push(format!(
            "{}- `{}`: {} ({})",
            "  ".repeat(depth),
            frame.name,
            self.format_value(frame.value),
            self.percent_text(frame.value)
        ));
        let mut children: Vec<_> = frame.children.iter().collect();
        children.sort_by(|a, b| b.value.total_cmp(&a.value));
        for child in children {
            self.fallback_tree(child, depth + 1, tree);
        }
    }
}

/// A palette slot from a hash of the name that's stable across launches, so a function keeps
/// its color (FNV-1a over the UTF-8 bytes).
#[uniffi::export]
pub fn rb_flame_color_index(name: String, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let mut hash: u32 = 2_166_136_261;
    for byte in name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    i64::from(hash) % count
}

// MARK: - logs

/// The filter key for log lines without a level.
const OTHER_LOG_KEY: &str = "other";

/// How many lines of one level a block has, for the level chips.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbLogLevelCount {
    /// None for lines without a level.
    pub level: Option<RbLogLevel>,
    pub count: i64,
    /// The level filter's key: the level's name, or "other".
    pub key: String,
    /// The chip text: the badge, or "OTHER".
    pub label: String,
}

const LOG_LEVELS: [RbLogLevel; 6] = [
    RbLogLevel::Trace,
    RbLogLevel::Debug,
    RbLogLevel::Info,
    RbLogLevel::Warn,
    RbLogLevel::Error,
    RbLogLevel::Fatal,
];

#[uniffi::export]
impl RbLogLevel {
    pub fn wire_name(&self) -> String {
        match self {
            RbLogLevel::Trace => "trace",
            RbLogLevel::Debug => "debug",
            RbLogLevel::Info => "info",
            RbLogLevel::Warn => "warn",
            RbLogLevel::Error => "error",
            RbLogLevel::Fatal => "fatal",
        }
        .into()
    }

    /// The badge text.
    pub fn label(&self) -> String {
        self.wire_name().to_uppercase()
    }
}

#[uniffi::export]
impl RbLogLine {
    /// The key the level filter uses: the level's name, or "other".
    pub fn filter_key(&self) -> String {
        self.level
            .map(|l| l.wire_name())
            .unwrap_or_else(|| OTHER_LOG_KEY.into())
    }
}

#[uniffi::export]
impl RbLogs {
    /// Counts for the level chips, most severe first, only the levels that appear.
    pub fn level_counts(&self) -> Vec<RbLogLevelCount> {
        let mut counts: HashMap<String, i64> = HashMap::new();
        for line in &self.lines {
            *counts.entry(line.filter_key()).or_insert(0) += 1;
        }
        let mut out: Vec<RbLogLevelCount> = LOG_LEVELS
            .iter()
            .rev()
            .filter_map(|level| {
                counts
                    .get(&level.wire_name())
                    .map(|&count| RbLogLevelCount {
                        level: Some(*level),
                        count,
                        key: level.wire_name(),
                        label: level.label(),
                    })
            })
            .collect();
        if let Some(&other) = counts.get(OTHER_LOG_KEY) {
            out.push(RbLogLevelCount {
                level: None,
                count: other,
                key: OTHER_LOG_KEY.into(),
                label: "OTHER".into(),
            });
        }
        out
    }

    /// The lines at `indices` back as text, for Copy.
    pub fn plain_text(&self, indices: Vec<i64>) -> String {
        indices
            .iter()
            .filter_map(|&i| usize::try_from(i).ok().and_then(|i| self.lines.get(i)))
            .map(|line| {
                [
                    line.time.clone(),
                    line.level.map(|l| l.label()),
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
}

impl RbLogs {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        let counts: Vec<String> = self
            .level_counts()
            .iter()
            .map(|c| format!("{} {}", c.count, c.label.to_lowercase()))
            .collect();
        out.push(counts.join(" · "));
        let all = (0..self.lines.len() as i64).collect();
        out.push(fenced(&self.plain_text(all), "text"));
        out.join("\n\n")
    }
}

// MARK: - code-tour

#[uniffi::export]
impl RbCodeTourStep {
    /// "line 30" or "lines 27–29".
    pub fn range_text(&self) -> String {
        if self.first_line == self.last_line {
            format!("line {}", self.first_line)
        } else {
            format!("lines {}–{}", self.first_line, self.last_line)
        }
    }
}

#[uniffi::export]
impl RbCodeTour {
    pub fn code_lines(&self) -> Vec<String> {
        text::lines(&self.code)
    }

    pub fn end_line(&self) -> i64 {
        self.start_line + text::lines(&self.code).len() as i64 - 1
    }

    /// "Step 2 of 3 · lines 27–29".
    pub fn step_caption(&self, index: i64) -> String {
        match usize::try_from(index).ok().and_then(|i| self.steps.get(i)) {
            Some(step) => format!(
                "Step {} of {} · {}",
                index + 1,
                self.steps.len(),
                step.range_text()
            ),
            None => String::new(),
        }
    }
}

impl RbCodeTour {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        let header: Vec<String> = [
            self.file.as_ref().map(|f| format!("`{f}`")),
            self.language.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !header.is_empty() {
            out.push(header.join(" · "));
        }
        // Numbered so the steps' line references read without the card.
        let numbered: Vec<String> = self
            .code_lines()
            .iter()
            .enumerate()
            .map(|(i, line)| format!("{:4}  {line}", self.start_line + i as i64))
            .collect();
        out.push(fenced(&numbered.join("\n"), "text"));
        let steps: Vec<String> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let range = step.range_text();
                let mut chars = range.chars();
                let capitalized = match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                };
                format!("{}. **{capitalized}**: {}", i + 1, step.note)
            })
            .collect();
        out.push(steps.join("\n"));
        out.join("\n\n")
    }
}

// MARK: - cron

#[uniffi::export]
impl RbCronEntry {
    /// The row's heading: the label, else the command, else the schedule.
    pub fn heading(&self) -> String {
        self.label
            .clone()
            .or_else(|| self.command.clone())
            .unwrap_or_else(|| self.schedule.clone())
    }

    /// The schedule in plain English, when it parsed.
    pub fn description(&self) -> Option<String> {
        self.parsed.as_ref().map(|s| s.description())
    }
}

/// "in 12 min", "in 3 h", "in 2 d" for a run `seconds` from now.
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

impl RbCron {
    pub fn markdown_fallback(&self) -> String {
        let mut out = Vec::new();
        if let Some(title) = &self.title {
            out.push(format!("**{title}**"));
        }
        if let Some(timezone) = &self.timezone {
            out.push(format!("Times in {timezone}."));
        }
        let entries: Vec<String> = self
            .entries
            .iter()
            .map(|entry| {
                let mut line = "- ".to_string();
                if let Some(label) = &entry.label {
                    line += &format!("**{label}**: ");
                }
                line += &format!("`{}`", entry.schedule);
                if let Some(description) = entry.description() {
                    line += &format!(": {description}");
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
}

#[cfg(test)]
mod tests;
