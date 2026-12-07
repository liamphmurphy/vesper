//! Loose JSON readers that match how the Swift cards read fence bodies (`ChatRichBlockJSON`,
//! `JSONValue` and the former `ActJSON`): blank strings count as missing, numbers may be written
//! as strings, and the first key that holds a usable value wins.

use serde_json::{Map, Number, Value};

use crate::rich_blocks::RbError;

pub type Object = Map<String, Value>;

/// A JSON number as Swift's `JSONValue` decodes it: an integer whenever the value is a whole
/// number that fits in an Int (so `1.0` reads as 1), otherwise a double.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    Int(i64),
    Double(f64),
}

pub fn num(n: &Number) -> Num {
    if let Some(i) = n.as_i64() {
        return Num::Int(i);
    }
    let d = n.as_f64().unwrap_or(0.0);
    // Int(exactly:): whole and within Int's range (2^63 itself doesn't fit).
    if d.fract() == 0.0 && (i64::MIN as f64..-(i64::MIN as f64)).contains(&d) {
        return Num::Int(d as i64);
    }
    Num::Double(d)
}

/// Swift's `.whitespaces`: spaces and tabs, but not line breaks.
pub fn is_space(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
}

/// Trimmed of Swift's `.whitespaces`.
pub fn trim_spaces(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Trimmed of Swift's `.whitespacesAndNewlines`, which is exactly Unicode White_Space.
pub fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// Swift's `Double(String)`: the whole text must be a number ("1.5", "1e3", "inf", "nan").
/// Hex floats, which Swift also accepts, aren't read.
pub fn double(s: &str) -> Option<f64> {
    s.parse::<f64>().ok()
}

/// Swift's `Int(String)`: an optional sign and ASCII digits.
pub fn int_text(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// The fence body as a JSON object, or the message naming the block that the card shows.
pub fn object(code: &str, kind: &str) -> Result<Object, RbError> {
    let trimmed = trim(code);
    if trimmed.is_empty() {
        return Err(RbError::invalid(format!("This {kind} block is empty.")));
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(obj)) => Ok(obj),
        Ok(_) => Err(RbError::invalid(format!(
            "A {kind} block must be a JSON object."
        ))),
        Err(_) => Err(RbError::invalid(format!(
            "This {kind} block isn't valid JSON."
        ))),
    }
}

/// A string value trimmed of whitespace and line breaks; None for anything else or blank.
pub fn trimmed_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let t = trim(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

/// The first key holding a non-blank string, trimmed.
pub fn string(obj: &Object, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(trimmed_string))
}

/// A number from an int, a double or a numeric string, from the first key that has one.
pub fn number(obj: &Object, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| obj.get(*k).and_then(value_number))
}

/// `number` for a single value.
pub fn value_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => Some(match num(n) {
            Num::Int(i) => i as f64,
            Num::Double(d) => d,
        }),
        Value::String(s) => double(trim_spaces(s)),
        _ => None,
    }
}

/// An integer from an int, a whole double under 1e15 or an integer string.
pub fn int(obj: &Object, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Value::Number(n) => match num(n) {
            Num::Int(i) => Some(i),
            Num::Double(d) if d.round() == d && d.abs() < 1e15 => Some(d as i64),
            Num::Double(_) => None,
        },
        Value::String(s) => int_text(trim_spaces(s)),
        _ => None,
    })
}

/// The first key holding a JSON boolean.
pub fn bool(obj: &Object, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| obj.get(*k)?.as_bool())
}

/// The objects in the first key holding an array (even an empty one), skipping anything else.
pub fn objects<'a>(obj: &'a Object, keys: &[&str]) -> Vec<&'a Object> {
    keys.iter()
        .find_map(|k| obj.get(*k)?.as_array())
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// A value personas write either as a string or a number, as text: trimmed, or a number written
/// out ("10" for 10, "1.5" for 1.5).
pub fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(_) => trimmed_string(value),
        Value::Number(n) => Some(match num(n) {
            Num::Int(i) => i.to_string(),
            Num::Double(d) => format_number(d, 2),
        }),
        _ => None,
    }
}

/// `value_text` for the first key that has one.
pub fn text(obj: &Object, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| obj.get(*k).and_then(value_text))
}

/// Strings from an array whose entries are strings, numbers or objects with a label, value or
/// title; repeats are dropped so chips get unique ids.
pub fn labels(obj: &Object, key: &str) -> Vec<String> {
    let Some(arr) = obj.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for entry in arr {
        let label = match entry {
            Value::String(_) | Value::Number(_) => value_text(entry),
            Value::Object(o) => text(o, &["label", "value", "title"]),
            _ => None,
        };
        if let Some(label) = label
            && !out.contains(&label)
        {
            out.push(label);
        }
    }
    out
}

/// `ActNumber.format`: up to `decimals` decimals with trailing zeros dropped ("2", "1.5").
pub fn format_number(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    let mut text = format!("{value:.decimals$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".into() } else { text }
}

/// Whether `text` is a real yyyy-MM-dd day, as `ActDay.date` checks it in Foundation's
/// Gregorian calendar: Julian before the October 1582 switch, and the ten skipped days invalid.
pub fn is_day(text: &str) -> bool {
    let parts: Vec<&str> = trim_spaces(text)
        .split('-')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 3 || parts[0].chars().count() != 4 {
        return false;
    }
    let (Some(y), Some(m), Some(d)) = (int_text(parts[0]), int_text(parts[1]), int_text(parts[2]))
    else {
        return false;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    let julian = (y, m, d) < (1582, 10, 15);
    if (y, m) == (1582, 10) && (5..15).contains(&d) {
        return false;
    }
    let leap = if julian {
        y % 4 == 0
    } else {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    };
    let days_in_month = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    d <= days_in_month
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_like_swift_json_value() {
        let obj: Object = serde_json::from_str(
            r#"{"a":1.0,"b":1.5,"c":" 7 ","d":"x","e":2.0,"f":1e15,"g":"2.5"}"#,
        )
        .unwrap();
        assert_eq!(text(&obj, &["a"]).as_deref(), Some("1"));
        assert_eq!(text(&obj, &["b"]).as_deref(), Some("1.5"));
        assert_eq!(int(&obj, &["c"]), Some(7));
        assert_eq!(int(&obj, &["d", "e"]), Some(2));
        assert_eq!(number(&obj, &["d", "g"]), Some(2.5));
        assert_eq!(int(&obj, &["g"]), None);
        assert_eq!(int(&obj, &["f"]), Some(1_000_000_000_000_000));
    }

    #[test]
    fn formats_numbers_without_trailing_zeros() {
        assert_eq!(format_number(2.0, 2), "2");
        assert_eq!(format_number(1.5, 2), "1.5");
        assert_eq!(format_number(0.125, 2), "0.12");
        assert_eq!(format_number(-0.001, 2), "0");
        assert_eq!(format_number(f64::INFINITY, 2), "0");
    }

    #[test]
    fn days_must_exist_in_the_calendar() {
        assert!(is_day("2026-12-24"));
        assert!(is_day(" 2024-02-29 "));
        assert!(!is_day("2026-02-29"));
        assert!(!is_day("2026-12-32"));
        assert!(!is_day("26-12-24"));
        assert!(!is_day("next monday"));
        assert!(is_day("1500-02-29"), "Julian leap year");
        assert!(!is_day("1582-10-10"), "skipped by the switch to Gregorian");
        assert!(
            is_day("2026--12-07"),
            "empty parts are dropped, like Swift's split"
        );
    }

    #[test]
    fn trims_spaces_but_not_newlines() {
        assert_eq!(trim_spaces("\t a \n"), "a \n");
        assert_eq!(trim("\t a \n\u{2028}"), "a");
    }
}
