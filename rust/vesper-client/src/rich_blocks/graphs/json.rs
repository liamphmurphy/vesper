//! JSON readers matching the Swift `JSONValue` accessors these blocks used (`trimmedString`,
//! `doubleVal`, `boolVal`): strict about types, unlike the looser readers of other groups, so a
//! number written as a string isn't a number here.

use serde_json::{Map, Value};

use crate::rich_blocks::RbError;

pub type Object = Map<String, Value>;

/// The fence body as a JSON object, or "This {kind} block isn't valid JSON." for anything else
/// (the Swift spec gave the same message for bad JSON and for a non-object root).
pub fn object(code: &str, kind: &str) -> Result<Object, RbError> {
    match serde_json::from_str::<Value>(code) {
        Ok(Value::Object(obj)) => Ok(obj),
        _ => Err(RbError::invalid(format!(
            "This {kind} block isn't valid JSON."
        ))),
    }
}

/// Trimmed of Swift's `.whitespacesAndNewlines`, which is exactly Unicode White_Space.
pub fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// `trimmedString`: a string value trimmed of whitespace and line breaks; None if blank.
pub fn trimmed_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let t = trim(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

/// `doubleVal`: a finite JSON number; strings don't count.
pub fn double(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|d| d.is_finite())
}

/// `boolVal`: a JSON boolean.
pub fn bool(value: Option<&Value>) -> Option<bool> {
    value?.as_bool()
}
