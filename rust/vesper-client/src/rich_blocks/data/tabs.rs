//! Markdown tabs (`tabs`) parser: 1 to 10 tabs with a label and markdown body.

use serde_json::Value;

use crate::rich_blocks::RbError;

use super::json::trimmed_string;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbTabsTab {
    pub id: u32,
    pub label: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbTabsSpec {
    pub title: Option<String>,
    pub tabs: Vec<RbTabsTab>,
}

#[uniffi::export]
pub fn parse_rb_tabs(source: String) -> Result<RbTabsSpec, RbError> {
    parse(&source)
}

fn parse(code: &str) -> Result<RbTabsSpec, RbError> {
    let invalid_root = || RbError::invalid("A tabs block needs JSON with 1 to 10 tabs.");
    let Value::Object(obj) = serde_json::from_str::<Value>(code).map_err(|_| invalid_root())?
    else {
        return Err(invalid_root());
    };
    let Some(raw_tabs) = obj
        .get("tabs")
        .and_then(Value::as_array)
        .filter(|t| !t.is_empty() && t.len() <= 10)
    else {
        return Err(invalid_root());
    };

    let mut tabs = Vec::with_capacity(raw_tabs.len());
    for (idx, raw) in raw_tabs.iter().enumerate() {
        let Some(t) = raw.as_object() else {
            return Err(RbError::invalid(format!(
                "Tab {} needs a label and markdown body.",
                idx + 1
            )));
        };
        let label = trimmed_string(t.get("label")).or_else(|| trimmed_string(t.get("title")));
        let body = t
            .get("body")
            .and_then(Value::as_str)
            .or_else(|| t.get("content").and_then(Value::as_str));
        let (Some(label), Some(body)) = (label, body) else {
            return Err(RbError::invalid(format!(
                "Tab {} needs a label and markdown body.",
                idx + 1
            )));
        };
        tabs.push(RbTabsTab {
            id: idx as u32,
            label,
            body: body.to_string(),
        });
    }

    Ok(RbTabsSpec {
        title: trimmed_string(obj.get("title")),
        tabs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tabs_and_aliases() {
        let spec = parse(
            r#"{"title":"Install","tabs":[{"label":"macOS","body":"brew install foo"},{"title":"Linux","content":"apt install foo"}]}"#,
        )
        .expect("valid tabs");
        assert_eq!(spec.title.as_deref(), Some("Install"));
        assert_eq!(spec.tabs.len(), 2);
        assert_eq!(spec.tabs[1].label, "Linux");
        assert_eq!(spec.tabs[1].body, "apt install foo");
    }

    #[test]
    fn rejects_invalid_tabs() {
        assert_eq!(
            parse(r#"{"tabs":[]}"#).unwrap_err(),
            RbError::invalid("A tabs block needs JSON with 1 to 10 tabs.")
        );
        assert_eq!(
            parse("{bad").unwrap_err(),
            RbError::invalid("A tabs block needs JSON with 1 to 10 tabs.")
        );
        assert_eq!(
            parse(r#"{"tabs":[{"label":"Only label"}]}"#).unwrap_err(),
            RbError::invalid("Tab 1 needs a label and markdown body.")
        );
    }
}
