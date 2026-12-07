//! Structured key-value spec card (`kv`) parser: JSON items, flat JSON objects, and plain
//! `Key: Value` lines with optional `[Section]` headers.

use serde_json::Value;

use crate::rich_blocks::RbError;

use super::json::{bool_val, format_json_number, object, trim, trimmed_string};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbKvItem {
    pub id: u32,
    pub key: String,
    pub value: String,
    pub tone: Option<String>,
    pub mono: bool,
    pub section: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbKvSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub items: Vec<RbKvItem>,
}

#[uniffi::export]
pub fn parse_rb_kv(source: String) -> Result<RbKvSpec, RbError> {
    parse(&source)
}

fn parse(code: &str) -> Result<RbKvSpec, RbError> {
    let trimmed = trim(code);
    if trimmed.is_empty() {
        return Err(RbError::invalid("KV block is empty."));
    }
    if trimmed.starts_with('{') {
        let obj = object(trimmed, "kv")?;
        let mut items = Vec::new();
        if let Some(raw_items) = obj.get("items").and_then(Value::as_array) {
            for (idx, raw) in raw_items.iter().enumerate() {
                let Some(entry) = raw.as_object() else {
                    return Err(RbError::invalid(format!(
                        "KV item {} needs a key and value.",
                        idx + 1
                    )));
                };
                let key =
                    trimmed_string(entry.get("key")).or_else(|| trimmed_string(entry.get("label")));
                let val = entry.get("value");
                let (Some(key), Some(val)) = (key, val) else {
                    return Err(RbError::invalid(format!(
                        "KV item {} needs a key and value.",
                        idx + 1
                    )));
                };
                items.push(RbKvItem {
                    id: idx as u32,
                    key,
                    value: stringify_value(val),
                    tone: trimmed_string(entry.get("tone")),
                    mono: bool_val(entry.get("mono")).unwrap_or(false),
                    section: trimmed_string(entry.get("section")),
                });
            }
        } else {
            // Flat object `{ "Host": "localhost", "Port": 5432 }`
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort();
            for (idx, key) in keys.into_iter().enumerate() {
                if key == "title" || key == "subtitle" {
                    continue;
                }
                if let Some(val) = obj.get(key) {
                    items.push(RbKvItem {
                        id: idx as u32,
                        key: key.clone(),
                        value: stringify_value(val),
                        tone: None,
                        mono: false,
                        section: None,
                    });
                }
            }
        }

        if items.is_empty() {
            return Err(RbError::invalid(
                "KV block needs at least one key-value item.",
            ));
        }
        return Ok(RbKvSpec {
            title: trimmed_string(obj.get("title")),
            subtitle: trimmed_string(obj.get("subtitle")),
            items,
        });
    }

    // Plain `Key: Value` text lines with optional `[Section]` headers
    let mut items = Vec::new();
    let mut section: Option<String> = None;
    for raw_line in trimmed.split('\n') {
        let line = trim(raw_line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.chars().count() > 2 {
            section = Some(trim(&line[1..line.len() - 1]).to_string());
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once(':') else {
            continue;
        };
        let k = trim(k_raw);
        let v = trim(v_raw);
        if !k.is_empty() && !v.is_empty() {
            items.push(RbKvItem {
                id: items.len() as u32,
                key: k.to_string(),
                value: v.to_string(),
                tone: None,
                mono: false,
                section: section.clone(),
            });
        }
    }

    if items.is_empty() {
        return Err(RbError::invalid(
            "KV block needs JSON items or 'Key: Value' lines.",
        ));
    }
    Ok(RbKvSpec {
        title: None,
        subtitle: None,
        items,
    })
}

fn stringify_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => format_json_number(n),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Null => "null".to_string(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_items_and_flat_object() {
        let spec = parse(
            r#"{"title":"Run","items":[{"key":"Status","value":"done","tone":"success"},{"label":"SHA","value":"abc123","mono":true},{"key":"Port","value":5432},{"key":"Empty","value":null}]}"#,
        )
        .expect("valid json items");
        assert_eq!(spec.title.as_deref(), Some("Run"));
        assert_eq!(spec.items.len(), 4);
        assert_eq!(spec.items[0].tone.as_deref(), Some("success"));
        assert!(spec.items[1].mono);
        assert_eq!(spec.items[2].value, "5432");
        assert_eq!(spec.items[3].value, "null");

        let flat = parse(r#"{"title":"DB","Host":"localhost","Port":5432,"TLS":true}"#)
            .expect("valid flat kv");
        assert_eq!(flat.title.as_deref(), Some("DB"));
        assert_eq!(flat.items.len(), 3);
        assert_eq!(flat.items[0].key, "Host");
        assert_eq!(flat.items[1].value, "5432");
        assert_eq!(flat.items[2].value, "true");
    }

    #[test]
    fn parses_plain_text_with_sections() {
        let spec = parse("[Server]\nHost: localhost\nPort: 8000\n[Auth]\nURL: https://example.com")
            .expect("valid text kv");
        assert_eq!(spec.items.len(), 3);
        assert_eq!(spec.items[0].section.as_deref(), Some("Server"));
        assert_eq!(spec.items[2].section.as_deref(), Some("Auth"));
        assert_eq!(spec.items[2].value, "https://example.com");
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(
            parse("   ").unwrap_err(),
            RbError::invalid("KV block is empty.")
        );
        assert_eq!(
            parse("{bad").unwrap_err(),
            RbError::invalid("This kv block isn't valid JSON.")
        );
        assert_eq!(
            parse(r#"{"items":[{"key":"x"}]}"#).unwrap_err(),
            RbError::invalid("KV item 1 needs a key and value.")
        );
        assert_eq!(
            parse(r#"{"title":"Only title"}"#).unwrap_err(),
            RbError::invalid("KV block needs at least one key-value item.")
        );
        assert_eq!(
            parse("no colons here").unwrap_err(),
            RbError::invalid("KV block needs JSON items or 'Key: Value' lines.")
        );
    }
}
