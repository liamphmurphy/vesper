//! `code-tour`: a piece of code explained one step at a time.

use super::json::{self, Json};
use super::text::{self, clamped, is_horizontal_space, swift_int};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCodeTour {
    pub title: Option<String>,
    pub file: Option<String>,
    pub language: Option<String>,
    /// CRLF folded to LF, trailing newlines dropped.
    pub code: String,
    pub start_line: i64,
    pub steps: Vec<RbCodeTourStep>,
}

/// One step: the highlighted lines `first_line ... last_line`, numbered as shown (from
/// `start_line`) and clamped to the code.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCodeTourStep {
    pub first_line: i64,
    pub last_line: i64,
    /// Markdown.
    pub note: String,
}

/// Parses a `code-tour` fence body.
#[uniffi::export]
pub fn parse_rb_code_tour(source: String) -> Result<RbCodeTour, RbError> {
    let obj = json::object(&source, "code-tour")?;
    let Some(raw) = obj
        .get("code")
        .and_then(Json::as_str)
        .filter(|s| !text::trimmed_all(s).is_empty())
    else {
        return Err(RbError::invalid("A code-tour block needs code."));
    };
    let mut body = raw.replace("\r\n", "\n");
    while body.ends_with('\n') {
        body.pop();
    }
    let start_line = clamped(json::int(&obj, &["startLine", "start"]).unwrap_or(1));
    let end_line = start_line + text::lines(&body).len() as i64 - 1;
    let raw_steps = json::objects(&obj, &["steps"]);
    if raw_steps.is_empty() {
        return Err(RbError::invalid(
            "A code-tour block needs steps, each with lines and a note.",
        ));
    }
    let steps: Vec<RbCodeTourStep> = raw_steps
        .into_iter()
        .filter_map(|s| {
            let note = json::string(s, &["note", "text"])?;
            let (low, high) = s
                .get("lines")
                .and_then(line_range)
                .or_else(|| s.get("line").and_then(line_range))?;
            if high < start_line || low > end_line {
                return None;
            }
            Some(RbCodeTourStep {
                first_line: low.max(start_line),
                last_line: high.min(end_line),
                note,
            })
        })
        .collect();
    if steps.is_empty() {
        return Err(RbError::invalid(format!(
            "None of the code-tour steps point at lines {start_line}–{end_line} of the code."
        )));
    }
    Ok(RbCodeTour {
        title: json::string(&obj, &["title"]),
        file: json::string(&obj, &["file", "path"]),
        language: json::string(&obj, &["language", "lang"]),
        code: body,
        start_line,
        steps,
    })
}

/// A whole double small enough to be a line number.
fn whole(d: f64) -> Option<i64> {
    (d.round() == d && d.abs() < 1e9).then_some(d as i64)
}

/// `30`, `"30"`, `"25-26"` (any dash), `[27, 29]` or `[30]`; a reversed range is turned round.
fn line_range(value: &Json) -> Option<(i64, i64)> {
    let range = |a: i64, b: i64| (a.min(b), a.max(b));
    match value {
        Json::Int(n) => Some((*n, *n)),
        Json::Double(d) => whole(*d).map(|n| (n, n)),
        Json::Str(s) => {
            let t = s.trim_matches(is_horizontal_space);
            if let Some(n) = swift_int(t) {
                return Some((n, n));
            }
            let m = regex!(r"^(\d+)\s*(?:-|–|—|\.\.|:)\s*(\d+)$").captures(t)?;
            Some(range(swift_int(&m[1])?, swift_int(&m[2])?))
        }
        Json::Array(items) => {
            let numbers: Vec<i64> = items
                .iter()
                .filter_map(|item| match item {
                    Json::Int(n) => Some(*n),
                    Json::Double(d) => whole(*d),
                    Json::Str(s) => swift_int(s.trim_matches(is_horizontal_space)),
                    _ => None,
                })
                .collect();
            let first = *numbers.first()?;
            Some(range(first, numbers.get(1).copied().unwrap_or(first)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(spec: &RbCodeTour) -> Vec<(i64, i64)> {
        spec.steps
            .iter()
            .map(|s| (s.first_line, s.last_line))
            .collect()
    }

    fn err(source: &str) -> String {
        parse_rb_code_tour(source.into()).unwrap_err().to_string()
    }

    #[test]
    fn parses_the_playbook_example() {
        let source = r#"{"title":"How a fence is classified","file":"macos/Sources/VesperCore/ChatEmbeds/EmbeddedBlock.swift","language":"swift","startLine":24,"code":"public static func classify(info: String?) -> EmbeddedBlockKind? {\n    let word = (info ?? \"\").trimmingCharacters(in: .whitespacesAndNewlines)\n        .split(whereSeparator: { $0.isWhitespace }).first.map { $0.lowercased() } ?? \"\"\n    switch word {\n    case \"math\": return .math\n    case \"mermaid\": return .mermaid\n    default: return nil\n    }\n}","steps":[{"lines":"25-26","note":"Only the first word of the info string counts, lowercased."},{"lines":[27,29],"note":"Each embed kind maps to one fence tag."},{"lines":30,"note":"Anything else stays an ordinary code block."}]}"#;
        let spec = parse_rb_code_tour(source.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("How a fence is classified"));
        assert_eq!(
            spec.file.as_deref(),
            Some("macos/Sources/VesperCore/ChatEmbeds/EmbeddedBlock.swift")
        );
        assert_eq!(spec.language.as_deref(), Some("swift"));
        assert_eq!(spec.start_line, 24);
        assert_eq!(text::lines(&spec.code).len(), 9);
        assert_eq!(ranges(&spec), [(25, 26), (27, 29), (30, 30)]);
    }

    #[test]
    fn clamps_and_drops_steps() {
        let spec = parse_rb_code_tour(r#"{"code":"a\r\nb\nc\nd\ne\n","startLine":10,"steps":[{"lines":"8-11","note":"clamped at the top"},{"lines":[13,20],"note":"clamped at the bottom"},{"lines":3,"note":"before the code"},{"lines":"15-18","note":"after the code"},{"lines":"12","note":"inside"},{"lines":"11","note":"   "},{"note":"no lines"}]}"#.into()).unwrap();
        // A trailing newline isn't a line.
        assert_eq!(spec.code, "a\nb\nc\nd\ne");
        assert_eq!(ranges(&spec), [(10, 11), (13, 14), (12, 12)]);
        let notes: Vec<_> = spec.steps.iter().map(|s| s.note.as_str()).collect();
        assert_eq!(
            notes,
            ["clamped at the top", "clamped at the bottom", "inside"]
        );
    }

    #[test]
    fn clamps_a_huge_start_line() {
        let spec = parse_rb_code_tour(r#"{"code":"a\nb","startLine":"9223372036854775807","steps":[{"lines":"1000000000-1000000001","note":"x"}]}"#.into()).unwrap();
        assert_eq!(spec.start_line, 1_000_000_000);
        assert_eq!(ranges(&spec), [(1_000_000_000, 1_000_000_001)]);
    }

    #[test]
    fn line_ranges() {
        assert_eq!(line_range(&Json::Str("5–8".into())), Some((5, 8)));
        assert_eq!(line_range(&Json::Str("8..5".into())), Some((5, 8)));
        assert_eq!(line_range(&Json::Str(" 7 ".into())), Some((7, 7)));
        assert_eq!(
            line_range(&Json::Array(vec![Json::Int(8), Json::Int(5)])),
            Some((5, 8))
        );
        assert_eq!(line_range(&Json::Array(vec![Json::Int(4)])), Some((4, 4)));
        assert_eq!(line_range(&Json::Double(3.0)), Some((3, 3)));
        assert_eq!(line_range(&Json::Double(3.5)), None);
        assert_eq!(line_range(&Json::Str("x".into())), None);
        assert_eq!(line_range(&Json::Array(vec![])), None);
    }

    #[test]
    fn errors() {
        assert_eq!(
            err(r#"{"steps":[{"lines":1,"note":"x"}]}"#),
            "A code-tour block needs code."
        );
        assert_eq!(
            err(r#"{"code":"a"}"#),
            "A code-tour block needs steps, each with lines and a note."
        );
        assert_eq!(
            err(r#"{"code":"a\nb","steps":[{"lines":9,"note":"x"}]}"#),
            "None of the code-tour steps point at lines 1–2 of the code."
        );
        assert_eq!(err("not json"), "This code-tour block isn't valid JSON.");
    }
}
