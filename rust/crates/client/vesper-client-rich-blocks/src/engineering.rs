//! Engineering rich blocks: `run`, `changeset`, `stacktrace`, `flame`, `logs`, `code-tour` and
//! `cron` (VesperCore's `ChatRichBlocksEngineering*.swift`). Most accept either the block's JSON
//! or raw text pasted from a terminal (test output, `git status`, a crash, folded stacks, log
//! lines, a crontab), so the persona can drop in what a command printed.
//!
//! Parsing, and what a card derives for display (summaries, folding, the cron schedule's
//! description, the markdown fallback), live here. The cron schedule's next runs need the clock
//! and time zones and stay with the Swift shell.

/// A regex compiled once, on first use. Swift's `wholeMatch` is written `^(?:…)$` here: without
/// the multi-line flag `^` and `$` anchor to the whole text.
macro_rules! regex {
    ($re:literal) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($re).expect("valid regex"));
        &*RE
    }};
}

mod cards;
mod changeset;
mod code_tour;
mod cron;
mod cron_describe;
mod flame;
mod json;
mod logs;
mod run;
mod stacktrace;
mod text;

pub use cards::{
    RbFlamePlacement, RbFlameSelfTime, RbLogLevelCount, RbRunOutcome, RbStackRow,
    rb_cron_relative_text, rb_flame_color_index, rb_format_duration,
};
pub use changeset::{RbChangeStatus, RbChangeset, RbChangesetFile, parse_rb_changeset};
pub use code_tour::{RbCodeTour, RbCodeTourStep, parse_rb_code_tour};
pub use cron::{RbCron, RbCronEntry, RbCronSchedule, parse_rb_cron, parse_rb_cron_schedule};
pub use flame::{RbFlame, RbFlameFrame, RbFlameNode, parse_rb_flame};
pub use logs::{RbLogLevel, RbLogLine, RbLogs, parse_rb_logs};
pub use run::{RbRun, RbRunEntry, RbRunFailure, RbRunSummary, parse_rb_run};
pub use stacktrace::{RbStackFrame, RbStacktrace, parse_rb_stacktrace};
