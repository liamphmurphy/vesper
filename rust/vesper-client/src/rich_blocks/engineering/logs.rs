//! `logs`: log lines worth scanning by level. The block's JSON, or raw lines of any common shape:
//! JSON log lines, logfmt, or text with a timestamp and a level word.

mod line;
#[cfg(test)]
mod tests;

use super::json::{self, Json};
use super::text;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbLogs {
    pub title: Option<String>,
    pub lines: Vec<RbLogLine>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbLogLine {
    pub time: Option<String>,
    pub level: Option<RbLogLevel>,
    pub source: Option<String>,
    /// The message, with any indented continuation lines (a stack trace) after a newline.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl RbLogLevel {
    /// A level from a word as logs write it (case-insensitive), None for any other word.
    fn from_word(word: &str) -> Option<Self> {
        Some(match word.to_lowercase().as_str() {
            "trace" | "trc" => Self::Trace,
            "debug" | "dbg" => Self::Debug,
            "info" | "inf" | "information" | "notice" => Self::Info,
            "warn" | "warning" | "wrn" => Self::Warn,
            "error" | "err" | "eror" => Self::Error,
            "fatal" | "ftl" | "panic" | "critical" | "crit" | "emerg" | "alert" => Self::Fatal,
            _ => return None,
        })
    }

    /// pino/bunyan numeric levels.
    fn from_number(n: f64) -> Self {
        match n {
            n if n < 15.0 => Self::Trace,
            n if n < 25.0 => Self::Debug,
            n if n < 35.0 => Self::Info,
            n if n < 45.0 => Self::Warn,
            n if n < 55.0 => Self::Error,
            _ => Self::Fatal,
        }
    }
}

/// Parses a `logs` fence body.
#[uniffi::export]
pub fn parse_rb_logs(source: String) -> Result<RbLogs, RbError> {
    if !json::looks_like_json(&source) || is_json_lines(&source) {
        return parse_raw(&source);
    }
    let obj = json::object(&source, "logs")?;
    // A single JSON log line is an object too, just without a lines list.
    if !obj.contains_key("lines") && (obj.contains_key("msg") || obj.contains_key("message")) {
        return parse_raw(&source);
    }
    let lines: Vec<RbLogLine> = json::objects(&obj, &["lines"])
        .into_iter()
        .filter_map(|l| {
            let message = l
                .get("message")
                .and_then(Json::as_str)
                .or_else(|| l.get("msg").and_then(Json::as_str))?;
            let message = text::trimmed_all(message);
            if message.is_empty() {
                return None;
            }
            Some(RbLogLine {
                time: json::string(l, &["time", "ts", "timestamp"]),
                level: json::string(l, &["level"]).and_then(|s| RbLogLevel::from_word(&s)),
                source: json::string(l, &["source", "logger"]),
                message: message.to_string(),
            })
        })
        .collect();
    if lines.is_empty() {
        return Err(RbError::invalid(
            "A logs block needs lines, each with a message.",
        ));
    }
    Ok(RbLogs {
        title: json::string(&obj, &["title"]),
        lines,
    })
}

/// JSON log lines (one object per line) start with `{` too; the block's own JSON has a `lines`
/// list, a log line doesn't.
fn is_json_lines(code: &str) -> bool {
    let lines = text::lines(code);
    let non_blank: Vec<&String> = lines.iter().filter(|l| !text::is_blank(l)).collect();
    if non_blank.len() <= 1 {
        return false;
    }
    let first = text::trimmed(non_blank[0]);
    first.starts_with('{') && first.ends_with('}') && !first.contains("\"lines\"")
}

fn parse_raw(code: &str) -> Result<RbLogs, RbError> {
    let mut lines: Vec<RbLogLine> = Vec::new();
    for raw in text::lines(code) {
        if text::is_blank(&raw) {
            continue;
        }
        if text::indent(&raw) > 0
            && let Some(last) = lines.last_mut()
        {
            last.message.push('\n');
            last.message.push_str(raw.trim_matches(text::is_newline));
            continue;
        }
        lines.push(line::parse_line(&text::trimmed(&raw)));
    }
    if lines.is_empty() {
        return Err(RbError::invalid("A logs block needs at least one line."));
    }
    Ok(RbLogs { title: None, lines })
}
