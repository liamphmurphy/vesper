//! Collapsible details (`details`) parser: JSON, fence-header summary, or `\n---\n` split.

use serde_json::Value;

use crate::rich_blocks::RbError;

use super::json::{bool_val, info_rest, trim, trimmed_string};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDetailsSpec {
    pub summary: String,
    pub body: String,
    pub default_open: bool,
}

#[uniffi::export]
pub fn parse_rb_details(source: String, info: Option<String>) -> Result<RbDetailsSpec, RbError> {
    parse(&source, info.as_deref())
}

fn parse(code: &str, info: Option<&str>) -> Result<RbDetailsSpec, RbError> {
    let trimmed = trim(code);
    if trimmed.is_empty() {
        return Err(RbError::invalid("Details block is empty."));
    }

    if trimmed.starts_with('{') {
        let invalid_json = || RbError::invalid("Details JSON needs 'summary' and 'body'.");
        let Value::Object(obj) =
            serde_json::from_str::<Value>(trimmed).map_err(|_| invalid_json())?
        else {
            return Err(invalid_json());
        };
        let summary =
            trimmed_string(obj.get("summary")).or_else(|| trimmed_string(obj.get("title")));
        let body = obj
            .get("body")
            .and_then(Value::as_str)
            .or_else(|| obj.get("content").and_then(Value::as_str));
        let (Some(summary), Some(body)) = (summary, body) else {
            return Err(invalid_json());
        };
        return Ok(RbDetailsSpec {
            summary,
            body: body.to_string(),
            default_open: bool_val(obj.get("open")).unwrap_or(false),
        });
    }

    // Fence header summary: ```details Show derivation
    if let Some(meta_summary) = info_rest(info) {
        return Ok(RbDetailsSpec {
            summary: meta_summary,
            body: trimmed.to_string(),
            default_open: false,
        });
    }

    // First-line summary separated by `---`
    let parts: Vec<&str> = trimmed.split("\n---\n").collect();
    if parts.len() >= 2 {
        let summary = trim(parts[0]);
        let body_joined = parts[1..].join("\n---\n");
        let body = trim(&body_joined);
        if !summary.is_empty() && !body.is_empty() {
            return Ok(RbDetailsSpec {
                summary: summary.to_string(),
                body: body.to_string(),
                default_open: false,
            });
        }
    }

    Err(RbError::invalid(
        r#"Details block needs JSON {"summary","body"} or a summary in the fence header."#,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_header_and_separator_forms() {
        let json = parse(
            r#"{"summary":"Full trace","open":true,"body":"**Bold** trace"}"#,
            None,
        )
        .expect("valid json details");
        assert_eq!(json.summary, "Full trace");
        assert_eq!(json.body, "**Bold** trace");
        assert!(json.default_open);

        let header = parse("Body text", Some("details Show more")).expect("valid header details");
        assert_eq!(header.summary, "Show more");
        assert_eq!(header.body, "Body text");
        assert!(!header.default_open);

        let sep = parse("Show derivation\n---\nLine 1\n---\nLine 2", None)
            .expect("valid separator details");
        assert_eq!(sep.summary, "Show derivation");
        assert_eq!(sep.body, "Line 1\n---\nLine 2");
    }

    #[test]
    fn rejects_invalid_details() {
        assert_eq!(
            parse("   ", None).unwrap_err(),
            RbError::invalid("Details block is empty.")
        );
        assert_eq!(
            parse(r#"{"summary":"Only summary"}"#, None).unwrap_err(),
            RbError::invalid("Details JSON needs 'summary' and 'body'.")
        );
        assert_eq!(
            parse("Just body without header or separator", None).unwrap_err(),
            RbError::invalid(
                r#"Details block needs JSON {"summary","body"} or a summary in the fence header."#
            )
        );
    }
}
