//! HTTP request/response card (`http`) parser.

use serde_json::Value;

use crate::rich_blocks::RbError;

use super::json::{double, format_json_number, object, trim, trimmed_string};
use super::json_tree::{RbJsonTree, build_tree};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbHttpHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbHttpSpec {
    pub title: Option<String>,
    pub method: String,
    pub url: String,
    pub status: Option<i64>,
    pub duration_ms: Option<i64>,
    pub size_bytes: Option<i64>,
    pub headers: Vec<RbHttpHeader>,
    pub json_body: Option<RbJsonTree>,
    pub text_body: Option<String>,
}

#[uniffi::export]
pub fn parse_rb_http(source: String) -> Result<RbHttpSpec, RbError> {
    parse(&source)
}

fn parse(code: &str) -> Result<RbHttpSpec, RbError> {
    let obj = object(code, "http")?;
    let method = trimmed_string(obj.get("method")).map(|m| m.to_uppercase());
    let url = trimmed_string(obj.get("url"));
    let (Some(method), Some(url)) = (method, url) else {
        return Err(RbError::invalid("An http block needs 'method' and 'url'."));
    };

    let status = double(obj.get("status")).map(|d| d.round() as i64);
    let duration_ms =
        double(obj.get("durationMs").or_else(|| obj.get("duration_ms"))).map(|d| d.round() as i64);
    let size_bytes =
        double(obj.get("sizeBytes").or_else(|| obj.get("size_bytes"))).map(|d| d.round() as i64);

    let mut headers = Vec::new();
    if let Some(h_obj) = obj.get("headers").and_then(Value::as_object) {
        let mut keys: Vec<&String> = h_obj.keys().collect();
        keys.sort();
        for k in keys {
            if let Some(v) = h_obj.get(k) {
                let value = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => format_json_number(n),
                    Value::Bool(b) => {
                        if *b {
                            "true".to_string()
                        } else {
                            "false".to_string()
                        }
                    }
                    _ => String::new(),
                };
                headers.push(RbHttpHeader {
                    name: k.clone(),
                    value,
                });
            }
        }
    }

    let mut json_body = None;
    let mut text_body = None;
    if let Some(body_val) = obj.get("body") {
        match body_val {
            Value::Object(_) | Value::Array(_) => {
                json_body = Some(build_tree(body_val));
            }
            Value::String(s) => {
                let trimmed = trim(s);
                if (trimmed.starts_with('{') || trimmed.starts_with('['))
                    && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                {
                    json_body = Some(build_tree(&parsed));
                } else {
                    text_body = Some(s.clone());
                }
            }
            Value::Null => {}
            other => {
                text_body = Some(other.to_string());
            }
        }
    }

    Ok(RbHttpSpec {
        title: trimmed_string(obj.get("title")),
        method,
        url,
        status,
        duration_ms,
        size_bytes,
        headers,
        json_body,
        text_body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_with_json_object_and_stringified_json_body() {
        let spec = parse(
            r#"{"method":"post","url":"https://api.example.com/v1/items","status":201,"durationMs":42,"size_bytes":128,"headers":{"X-Num":3,"Content-Type":"application/json"},"body":{"ok":true}}"#,
        )
        .expect("valid http");
        assert_eq!(spec.method, "POST");
        assert_eq!(spec.status, Some(201));
        assert_eq!(spec.duration_ms, Some(42));
        assert_eq!(spec.size_bytes, Some(128));
        assert_eq!(spec.headers.len(), 2);
        assert_eq!(spec.headers[0].name, "Content-Type");
        assert_eq!(spec.headers[1].value, "3");
        assert!(spec.json_body.is_some());
        assert!(spec.text_body.is_none());

        let string_json =
            parse(r#"{"method":"GET","url":"/health","body":"{\"ok\":true}"}"#).expect("valid");
        assert!(string_json.json_body.is_some());
        assert!(string_json.text_body.is_none());

        let plain_text = parse(r#"{"method":"GET","url":"/health","body":"ok"}"#).expect("valid");
        assert!(plain_text.json_body.is_none());
        assert_eq!(plain_text.text_body.as_deref(), Some("ok"));
    }

    #[test]
    fn rejects_invalid_http_blocks() {
        assert_eq!(
            parse("{bad").unwrap_err(),
            RbError::invalid("This http block isn't valid JSON.")
        );
        assert_eq!(
            parse(r#"{"method":"GET"}"#).unwrap_err(),
            RbError::invalid("An http block needs 'method' and 'url'.")
        );
    }
}
