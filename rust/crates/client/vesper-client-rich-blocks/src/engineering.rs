//! Engineering rich blocks: `run`, `changeset`, `stacktrace`, `flame`, `logs`, `code-tour` and
//! `cron` (VesperCore's `ChatRichBlocksEngineering*.swift`). Most accept either the block's JSON
//! or raw text pasted from a terminal (test output, `git status`, a crash, folded stacks, log
//! lines, a crontab), so the persona can drop in what a command printed.
//!
//! Parsing lives in each kind's module; what a card derives for display (summaries, folding,
//! the cron schedule's description, markdown fallbacks) lives in `display`. Only a cron
//! schedule's next runs, which need the clock and time zones, stay with the Swift specs.

/// A regex compiled once, on first use. Swift's `wholeMatch` is written `^(?:…)$` here: without
/// the multi-line flag `^` and `$` anchor to the whole text.
macro_rules! regex {
    ($re:literal) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($re).expect("valid regex"));
        &*RE
    }};
}

mod changeset;
mod code_tour;
mod cron;
mod display;
mod flame;
mod flame_chart;
mod json;
mod logs;
mod run;
mod stacktrace;
mod text;

pub use changeset::{RbChangeStatus, RbChangeset, RbChangesetFile, parse_rb_changeset};
pub use code_tour::{RbCodeTour, RbCodeTourStep, parse_rb_code_tour};
pub use cron::{RbCron, RbCronEntry, RbCronSchedule, parse_rb_cron, parse_rb_cron_schedule};
pub use display::*;
pub use flame::{RbFlame, RbFlameFrame, parse_rb_flame};
pub use flame_chart::*;
pub use logs::{RbLogLevel, RbLogLine, RbLogs, parse_rb_logs};
pub use run::{RbRun, RbRunEntry, RbRunFailure, RbRunSummary, parse_rb_run};
pub use stacktrace::{RbStackFrame, RbStacktrace, parse_rb_stacktrace};
