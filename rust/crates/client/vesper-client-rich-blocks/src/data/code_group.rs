//! Tabbed code group (`code-group`) parser: 1 to 12 tabs with language inference/normalization
//! and 1-based highlighted line ranges.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::RbError;

use super::json::{object, trim, trimmed_string};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCodeGroupTab {
    pub id: u32,
    pub label: String,
    pub language: Option<String>,
    pub code: String,
    pub note: Option<String>,
    /// Sorted 1-based highlighted line numbers.
    pub highlighted_lines: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCodeGroupSpec {
    pub title: Option<String>,
    pub tabs: Vec<RbCodeGroupTab>,
}

#[uniffi::export]
pub fn parse_rb_code_group(source: String) -> Result<RbCodeGroupSpec, RbError> {
    parse(&source)
}

fn parse(code: &str) -> Result<RbCodeGroupSpec, RbError> {
    let obj = object(code, "code-group")?;
    let raw_tabs = obj
        .get("tabs")
        .and_then(Value::as_array)
        .or_else(|| obj.get("files").and_then(Value::as_array));
    let Some(raw_tabs) = raw_tabs.filter(|t| !t.is_empty() && t.len() <= 12) else {
        return Err(RbError::invalid("A code-group block needs 1 to 12 tabs."));
    };

    let mut tabs = Vec::with_capacity(raw_tabs.len());
    for (idx, raw) in raw_tabs.iter().enumerate() {
        let Some(t) = raw.as_object() else {
            return Err(RbError::invalid(format!(
                "Code tab {} needs a label and code string.",
                idx + 1
            )));
        };
        let label = trimmed_string(t.get("label"))
            .or_else(|| trimmed_string(t.get("path")))
            .or_else(|| trimmed_string(t.get("filename")));
        let snippet = t.get("code").and_then(Value::as_str);
        let (Some(label), Some(snippet)) = (label, snippet) else {
            return Err(RbError::invalid(format!(
                "Code tab {} needs a label and code string.",
                idx + 1
            )));
        };

        let raw_lang = trimmed_string(t.get("language"))
            .or_else(|| trimmed_string(t.get("lang")))
            .or_else(|| infer_language(&label));
        let normalized_lang = raw_lang.map(|lang| {
            language_from_fence(&lang)
                .map(str::to_string)
                .unwrap_or_else(|| lang.to_lowercase())
        });
        let highlights = parse_line_ranges(t.get("highlight").or_else(|| t.get("highlights")));

        tabs.push(RbCodeGroupTab {
            id: idx as u32,
            label,
            language: normalized_lang,
            code: snippet.to_string(),
            note: trimmed_string(t.get("note")),
            highlighted_lines: highlights,
        });
    }

    Ok(RbCodeGroupSpec {
        title: trimmed_string(obj.get("title")),
        tabs,
    })
}

fn parse_line_ranges(raw: Option<&Value>) -> Vec<u32> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = BTreeSet::new();
    for entry in arr {
        if let Some(n) = entry.as_i64()
            && n > 0
            && n <= i64::from(u32::MAX)
        {
            out.insert(n as u32);
        } else if let Some(s) = trimmed_string(Some(entry)) {
            let parts: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).collect();
            if parts.len() == 2
                && let (Ok(lo), Ok(hi)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>())
                && lo > 0
                && hi >= lo
                && hi - lo <= 200
                && hi <= i64::from(u32::MAX)
            {
                for line in lo..=hi {
                    out.insert(line as u32);
                }
            } else if let Ok(single) = s.parse::<i64>()
                && single > 0
                && single <= i64::from(u32::MAX)
            {
                out.insert(single as u32);
            }
        }
    }
    out.into_iter().collect()
}

fn infer_language(filename: &str) -> Option<String> {
    let dot = filename.rfind('.')?;
    Some(filename[dot + 1..].to_lowercase())
}

/// Mirrors `MarkdownSource.language(fromFence:)` so inferred/explicit languages match Shiki names.
fn language_from_fence(info: &str) -> Option<&'static str> {
    let word = trim(info)
        .split_whitespace()
        .next()
        .map(str::to_lowercase)
        .unwrap_or_default();
    match word.as_str() {
        "ts" | "typescript" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "javascript" => Some("javascript"),
        "jsx" => Some("jsx"),
        "json" => Some("json"),
        "go" | "golang" => Some("go"),
        "py" | "python" => Some("python"),
        "rb" | "ruby" => Some("ruby"),
        "rs" | "rust" => Some("rust"),
        "java" => Some("java"),
        "kt" | "kotlin" => Some("kotlin"),
        "swift" => Some("swift"),
        "c" => Some("c"),
        "cpp" | "c++" => Some("cpp"),
        "cs" | "csharp" => Some("csharp"),
        "php" => Some("php"),
        "sh" | "bash" | "shell" | "zsh" => Some("shellscript"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "md" | "markdown" => Some("markdown"),
        "html" => Some("html"),
        "css" => Some("css"),
        "scss" => Some("scss"),
        "sql" => Some("sql"),
        "dockerfile" => Some("docker"),
        "make" | "makefile" => Some("make"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tabs_infers_language_and_expands_highlights() {
        let json = r#"{
            "title": "Migration",
            "tabs": [
                {"label": "main.go", "note": "  Entry point  ", "code": "package main\nfunc main() {}", "highlight": [1, "2-4", "7"]},
                {"path": "src/app.ts", "code": "const x = 1", "highlights": ["10-300", 0, -1, "2"]},
                {"filename": "README", "lang": "SH", "code": "echo hi"}
            ]
        }"#;
        let spec = parse(json).expect("valid code-group");
        assert_eq!(spec.title.as_deref(), Some("Migration"));
        assert_eq!(spec.tabs.len(), 3);
        assert_eq!(spec.tabs[0].language.as_deref(), Some("go"));
        assert_eq!(spec.tabs[0].note.as_deref(), Some("Entry point"));
        assert!(spec.tabs[1].note.is_none());
        assert_eq!(spec.tabs[0].highlighted_lines, vec![1, 2, 3, 4, 7]);
        assert_eq!(spec.tabs[1].language.as_deref(), Some("typescript"));
        assert_eq!(spec.tabs[1].highlighted_lines, vec![2]);
        assert_eq!(spec.tabs[2].language.as_deref(), Some("shellscript"));
    }

    #[test]
    fn supports_files_alias_and_validates_limits() {
        let json = r#"{"files":[{"label":"a.rs","code":""}]}"#;
        let spec = parse(json).expect("valid files alias");
        assert_eq!(spec.tabs[0].language.as_deref(), Some("rust"));
        assert_eq!(spec.tabs[0].code, "");

        assert_eq!(
            parse("{bad").unwrap_err(),
            RbError::invalid("This code-group block isn't valid JSON.")
        );
        assert_eq!(
            parse(r#"{"tabs":[]}"#).unwrap_err(),
            RbError::invalid("A code-group block needs 1 to 12 tabs.")
        );
        assert_eq!(
            parse(r#"{"tabs":[{"label":"a.go"}]}"#).unwrap_err(),
            RbError::invalid("Code tab 1 needs a label and code string.")
        );
    }
}
