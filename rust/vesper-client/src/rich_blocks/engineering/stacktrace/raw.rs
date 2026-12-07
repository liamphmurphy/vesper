//! Raw traces, read by the language whose tells the text has.

use super::{RbStackFrame, RbStacktrace, is_library_frame};
use crate::rich_blocks::RbError;
use crate::rich_blocks::engineering::text::{self, swift_int};

struct Parsed {
    error: Option<String>,
    language: &'static str,
    frames: Vec<RbStackFrame>,
}

pub(super) fn parse(code: &str) -> Result<RbStacktrace, RbError> {
    let lines = text::lines(code);
    let any = |f: &dyn Fn(&str) -> bool| lines.iter().any(|l| f(l));
    let parsed = if any(&|l| {
        is_goroutine_header(l) || regex!(r"^\s+\S+\.go:\d+(?: \+0x[0-9a-fA-F]+)?\s*$").is_match(l)
    }) {
        parse_go(&lines)
    } else if any(&|l| {
        l.contains("Traceback (most recent call last)")
            || regex!(r#"^\s*File ".+", line \d+.*$"#).is_match(l)
    }) {
        parse_python(&lines)
    } else if any(&|l| {
        regex!(r"^\s*at [^\s(]+\([^)]*\)\s*$").is_match(l) || l.contains("Exception in thread")
    }) {
        parse_java(&lines)
    } else if any(&|l| {
        regex!(r"^\s*\d+\s+(?:\S+\s+)?(?:\[\w+\]\s+)*0x[0-9a-fA-F]+ .+$").is_match(l)
            || l.contains("Fatal error")
    }) {
        // Before JavaScript: Swift's `at /path/File.swift:42` lines look like JS frames.
        parse_swift(&lines)
    } else {
        parse_javascript(&lines)
    };
    if parsed.frames.is_empty() {
        return Err(RbError::invalid(
            "A stacktrace block needs frames; no Go, Swift, Python, JavaScript or Java frames were found in this text.",
        ));
    }
    Ok(RbStacktrace {
        title: None,
        error: parsed.error,
        language: Some(parsed.language.to_string()),
        frames: parsed.frames,
    })
}

fn frame(
    function: Option<String>,
    file: Option<String>,
    line: Option<i64>,
    column: Option<i64>,
    module: Option<&str>,
    language: &str,
) -> RbStackFrame {
    let in_app = !is_library_frame(function.as_deref(), file.as_deref(), module, Some(language));
    RbStackFrame {
        function,
        file,
        line,
        column,
        in_app,
        ..Default::default()
    }
}

fn is_goroutine_header(line: &str) -> bool {
    regex!(r"^goroutine \d+ \[.*\]:\s*$").is_match(line)
}

/// `panic: …`, then `goroutine 1 [running]:`, then function / `\tpath:line +0x1d` pairs. Only
/// the first goroutine is read: it's the one that panicked.
fn parse_go(lines: &[String]) -> Parsed {
    let header = lines.iter().position(|l| is_goroutine_header(l));
    let error_lines: Vec<&String> = lines[..header.unwrap_or(0)]
        .iter()
        .filter(|l| !text::is_blank(l) && !l.starts_with("[signal"))
        .collect();
    let mut frames = Vec::new();
    let mut function: Option<String> = None;
    for line in &lines[header.map_or(0, |h| h + 1)..] {
        if is_goroutine_header(line) {
            break;
        }
        if text::is_blank(line) {
            if !frames.is_empty() {
                break;
            }
            continue;
        }
        if let Some(m) = regex!(r"^\s+(.+?):(\d+)(?: \+0x[0-9a-fA-F]+)?\s*$").captures(line) {
            frames.push(frame(
                function.take(),
                Some(m[1].to_string()),
                swift_int(&m[2]),
                None,
                None,
                "go",
            ));
        } else if text::indent(line) == 0 {
            let mut name = text::trimmed(line);
            if let Some(m) = regex!(r"^(created by .+?)(?: in goroutine \d+)?$").captures(&name) {
                name = m[1].to_string();
            } else if let Some(paren) = name.rfind('(')
                && name.ends_with(')')
            {
                name.truncate(paren);
            }
            if header.is_none() && (name.starts_with("panic:") || name.starts_with("fatal error:"))
            {
                continue;
            }
            function = Some(name);
        }
    }
    let error = match header {
        None => lines
            .iter()
            .find(|l| l.starts_with("panic:") || l.starts_with("fatal error:")),
        Some(_) => error_lines.first().copied(),
    };
    Parsed {
        error: error.map(|e| text::trimmed(e)),
        language: "go",
        frames,
    }
}

/// `Traceback (most recent call last):`, `  File "path", line N, in func` with the source line
/// under it, and the error as the last unindented line. A chained exception's heading ("During
/// handling of the above exception…") starts a new section.
fn parse_python(lines: &[String]) -> Parsed {
    let mut frames: Vec<RbStackFrame> = Vec::new();
    let mut error: Option<String> = None;
    let mut pending_cause: Option<String> = None;
    let mut expect_code = false;
    for line in lines.iter().filter(|l| !text::is_blank(l)) {
        if let Some(m) = regex!(r#"^\s*File "(.+?)", line (\d+)(?:, in (.+))?\s*$"#).captures(line)
        {
            let mut f = frame(
                m.get(3).map(|s| s.as_str().to_string()),
                Some(m[1].to_string()),
                swift_int(&m[2]),
                None,
                None,
                "python",
            );
            f.cause = pending_cause.take();
            frames.push(f);
            expect_code = true;
            continue;
        }
        if expect_code && text::indent(line) > 0 {
            let code = text::trimmed(line);
            if !regex!(r"^[\^~\s]+$").is_match(&code)
                && let Some(last) = frames.last_mut()
                && last.code.is_none()
            {
                last.code = Some(code);
            }
            continue;
        }
        expect_code = false;
        if text::indent(line) != 0 || line.starts_with("Traceback (") {
            continue;
        }
        if line.starts_with("During handling of the above exception")
            || line.starts_with("The above exception was the direct cause")
        {
            let heading = text::trimmed(line);
            pending_cause = Some(match &error {
                Some(e) => format!("{e} — {heading}"),
                None => heading,
            });
            continue;
        }
        error = Some(text::trimmed(line));
    }
    Parsed {
        error,
        language: "python",
        frames,
    }
}

/// `Error: message` then `    at fn (path:line:col)` or `    at path:line:col`.
fn parse_javascript(lines: &[String]) -> Parsed {
    let mut frames = Vec::new();
    let mut error_lines = Vec::new();
    for line in lines.iter().filter(|l| !text::is_blank(l)) {
        let Some(m) = regex!(r"^\s+at (.+)$").captures(line) else {
            if frames.is_empty() {
                error_lines.push(text::trimmed(line));
            }
            continue;
        };
        let mut function = None;
        let mut location = text::trimmed(&m[1]);
        if let Some(call) = regex!(r"^(.*?) \((.*)\)$").captures(&location) {
            function = Some(call[1].to_string());
            location = call[2].to_string();
        }
        if let Some(rest) = location.strip_prefix("file://") {
            location = rest.to_string();
        }
        if let Some(loc) = regex!(r"^(.+):(\d+):(\d+)$").captures(&location) {
            frames.push(frame(
                function,
                Some(loc[1].to_string()),
                swift_int(&loc[2]),
                swift_int(&loc[3]),
                None,
                "javascript",
            ));
        } else if let Some(loc) = regex!(r"^(.+):(\d+)$").captures(&location) {
            frames.push(frame(
                function,
                Some(loc[1].to_string()),
                swift_int(&loc[2]),
                None,
                None,
                "javascript",
            ));
        } else {
            // `at Array.map (<anonymous>)`, `(native)`, `(index 0)`: the runtime's own code.
            frames.push(RbStackFrame {
                function: Some(function.unwrap_or(location)),
                in_app: false,
                ..Default::default()
            });
        }
    }
    Parsed {
        error: (!error_lines.is_empty()).then(|| error_lines.join("\n")),
        language: "javascript",
        frames,
    }
}

/// `Exception in thread "main" java.lang.X: msg`, `\tat pkg.Class.method(File.java:42)`,
/// `Caused by: …` sections and `... N more` elisions (skipped). Kotlin prints the same.
fn parse_java(lines: &[String]) -> Parsed {
    let mut frames = Vec::new();
    let mut error: Option<String> = None;
    let mut pending_cause: Option<String> = None;
    for line in lines.iter().filter(|l| !text::is_blank(l)) {
        let text = text::trimmed(line);
        if let Some(m) = regex!(r"^at ([^\s(]+)\((.*)\)$").captures(&text) {
            let mut function = m[1].to_string();
            if let Some(slash) = function.rfind('/') {
                function = function[slash + 1..].to_string();
            }
            let mut f = if let Some(loc) = regex!(r"^(.+?):(\d+)$").captures(&m[2]) {
                frame(
                    Some(function),
                    Some(loc[1].to_string()),
                    swift_int(&loc[2]),
                    None,
                    None,
                    "java",
                )
            } else {
                let file = match &m[2] {
                    "Native Method" | "Unknown Source" | "" => None,
                    other => Some(other.to_string()),
                };
                frame(Some(function), file, None, None, None, "java")
            };
            f.cause = pending_cause.take();
            frames.push(f);
        } else if text.starts_with("Caused by:") || text.starts_with("Suppressed:") {
            pending_cause = Some(text);
        } else if regex!(r"^\.\.\. \d+ (?:more|common frames omitted)$").is_match(&text) {
            continue;
        } else if error.is_none() {
            let message = match regex!(r#"^Exception in thread "[^"]*" (.+)$"#).captures(&text) {
                Some(m) => m[1].to_string(),
                None => text,
            };
            error = Some(message);
        }
    }
    Parsed {
        error,
        language: "java",
        frames,
    }
}

/// Swift crash output: the `Fatal error:` line, then numbered frames in either the classic
/// `3  Vesper  0x… Module.function + 12` form or the runtime backtracer's
/// `3 [ra] 0x… function + 12 in Vesper at /path/File.swift:42:5`, with an optional
/// `at /path/File.swift:42` on the frame's own line or the next.
fn parse_swift(lines: &[String]) -> Parsed {
    let mut frames: Vec<RbStackFrame> = Vec::new();
    let mut error: Option<String> = None;
    let mut first_other: Option<String> = None;
    let int = |m: &regex::Captures, i: usize| m.get(i).and_then(|s| swift_int(s.as_str()));
    let string = |m: &regex::Captures, i: usize| m.get(i).map(|s| s.as_str().to_string());
    for line in lines.iter().filter(|l| !text::is_blank(l)) {
        let text = text::trimmed(line);
        if let Some(m) = regex!(
            r"^\d+\s+(?:\[\w+\]\s+)*0x[0-9a-fA-F]+ (.+?) in (\S+)(?: at (.+?):(\d+)(?::(\d+))?)?$"
        )
        .captures(&text)
        {
            frames.push(frame(
                Some(strip_offset(&m[1])),
                string(&m, 3),
                int(&m, 4),
                int(&m, 5),
                Some(&m[2]),
                "swift",
            ));
        } else if let Some(m) =
            regex!(r"^\d+\s+(\S+)\s+0x[0-9a-fA-F]+\s+(.+?)(?: at (.+?):(\d+)(?::(\d+))?)?$")
                .captures(&text)
        {
            frames.push(frame(
                Some(strip_offset(&m[2])),
                string(&m, 3),
                int(&m, 4),
                int(&m, 5),
                Some(&m[1]),
                "swift",
            ));
        } else if let Some(m) = regex!(r"^at (/.+?):(\d+)(?::(\d+))?$").captures(&text)
            && let Some(last) = frames.last_mut()
            && last.file.is_none()
        {
            last.file = Some(m[1].to_string());
            last.line = int(&m, 2);
            last.column = int(&m, 3);
            last.in_app =
                last.in_app && !is_library_frame(None, last.file.as_deref(), None, Some("swift"));
        } else if error.is_none()
            && regex!(r"(Fatal error|fatal error|Precondition failed|Assertion failed)")
                .is_match(&text)
        {
            error = Some(text);
        } else if first_other.is_none() && frames.is_empty() {
            first_other = Some(text);
        }
    }
    Parsed {
        error: error.or(first_other),
        language: "swift",
        frames,
    }
}

/// `Module.function + 12` → `Module.function`.
fn strip_offset(s: &str) -> String {
    match regex!(r"^(.+?) \+ \d+$").captures(s) {
        Some(m) => m[1].to_string(),
        None => s.to_string(),
    }
}
