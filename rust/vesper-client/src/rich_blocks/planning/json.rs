//! The loose JSON reading the planning kinds share, matching how the Swift app read a fence body
//! (`ChatRichBlockJSON`, `JSONValue` and its `trimmedString`) so a block parses the same either
//! side of the port.

use serde_json::{Map, Value};

use crate::rich_blocks::RbError;

pub(crate) type Object = Map<String, Value>;

/// The fence body as a JSON object, or the error the card shows naming the block.
pub(crate) fn object(code: &str, kind: &str) -> Result<Object, RbError> {
    let trimmed = code.trim();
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

/// A JSON number as Swift's decoder sorted it: an integer when it fits an `Int` exactly (`1.0`
/// and `1e3` included), else a double.
pub(crate) enum Num {
    Int(i64),
    Double(f64),
}

pub(crate) fn num(n: &serde_json::Number) -> Num {
    if let Some(i) = n.as_i64() {
        return Num::Int(i);
    }
    let d = n.as_f64().unwrap_or(f64::NAN);
    // 2^63 itself doesn't fit, so the upper bound is exclusive.
    if d.fract() == 0.0 && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&d)
    {
        Num::Int(d as i64)
    } else {
        Num::Double(d)
    }
}

/// A string value trimmed of whitespace and line breaks; nil when blank or not a string
/// (`JSONValue.trimmedString`). Rust's `trim` drops the same set as Swift's
/// `.whitespacesAndNewlines`: the Unicode White_Space characters.
pub(crate) fn trimmed_string(value: &Value) -> Option<String> {
    let t = value.as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The first of `keys` holding a non-blank string, trimmed.
pub(crate) fn string(obj: &Object, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(trimmed_string))
}

/// The first of `keys` holding a number or a numeric string; a string that doesn't parse moves
/// on to the next key, as Swift's did.
pub(crate) fn number(obj: &Object, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Value::Number(n) => Some(match num(n) {
            Num::Int(i) => i as f64,
            Num::Double(d) => d,
        }),
        Value::String(s) => swift_double(trim_horizontal(s)),
        _ => None,
    })
}

/// The first of `keys` holding an integer, a whole double below 1e15 or an integer string.
pub(crate) fn int(obj: &Object, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Value::Number(n) => match num(n) {
            Num::Int(i) => Some(i),
            Num::Double(d) if d.round() == d && d.abs() < 1e15 => Some(d as i64),
            Num::Double(_) => None,
        },
        Value::String(s) => trim_horizontal(s).parse::<i64>().ok(),
        _ => None,
    })
}

/// The first of `keys` holding a boolean.
pub(crate) fn bool(obj: &Object, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| obj.get(*k)?.as_bool())
}

/// The first of `keys` holding an array, as its non-blank strings, trimmed.
pub(crate) fn strings(obj: &Object, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|k| obj.get(*k)?.as_array())
        .map(|arr| arr.iter().filter_map(trimmed_string).collect())
        .unwrap_or_default()
}

/// The first of `keys` holding an array, as its objects, skipping anything else.
pub(crate) fn objects<'a>(obj: &'a Object, keys: &[&str]) -> Vec<&'a Object> {
    keys.iter()
        .find_map(|k| obj.get(*k)?.as_array())
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

/// Swift's `.whitespaces`: Unicode spaces and tabs, not line breaks.
pub(crate) fn trim_horizontal(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
    })
}

/// `Double(_: String)` as Swift reads it: C `strtod` over the whole string, so `inf`, `nan` and
/// hex floats parse, any leading or trailing junk (whitespace included) fails, and a value that
/// overflows to infinity or underflows to zero is nil rather than clamped. Swift hands strtod a C
/// string, so it stops at the first NUL.
pub(crate) fn swift_double(text: &str) -> Option<f64> {
    let text = text.split('\0').next().unwrap_or("");
    let (negative, body) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let lower = body.to_ascii_lowercase();
    let magnitude = if lower == "inf" || lower == "infinity" {
        f64::INFINITY
    } else if lower == "nan"
        || lower == "snan"
        || (lower.starts_with("nan(")
            && lower.ends_with(')')
            && lower[4..lower.len() - 1]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    {
        f64::NAN
    } else if let Some(hex) = lower.strip_prefix("0x") {
        hex_float(hex)?
    } else {
        // Rust's float grammar is strtod's decimal one minus the forms handled above.
        if !body
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.')
        {
            return None;
        }
        let value: f64 = body.parse().ok()?;
        let mantissa = body.split(['e', 'E']).next().unwrap_or("");
        let nonzero = mantissa.bytes().any(|b| (b'1'..=b'9').contains(&b));
        if value.is_infinite() || (value == 0.0 && nonzero) {
            return None; // ERANGE
        }
        value
    };
    Some(if negative { -magnitude } else { magnitude })
}

/// The digits after `0x`: hex digits with an optional point, then an optional binary exponent.
fn hex_float(text: &str) -> Option<f64> {
    let (digits, exp) = match text.split_once('p') {
        Some((d, e)) => (d, Some(e)),
        None => (text, None),
    };
    let (int_part, frac_part) = digits.split_once('.').unwrap_or((digits, ""));
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let all_hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    if !all_hex(int_part) || !all_hex(frac_part) {
        return None;
    }
    let mut exponent: i64 = match exp {
        None => 0,
        Some(e) => {
            let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            e.parse::<i64>().unwrap_or(if e.starts_with('-') {
                i64::MIN / 2
            } else {
                i64::MAX / 2
            })
        }
    };
    // Keep the first 60 significant bits exactly; later digits only nudge the rounding.
    let mut mantissa: u64 = 0;
    let mut nonzero = false;
    for (i, b) in int_part.bytes().chain(frac_part.bytes()).enumerate() {
        let d = u64::from((b as char).to_digit(16).unwrap_or(0));
        nonzero |= d != 0;
        if mantissa >> 56 == 0 {
            mantissa = mantissa * 16 + d;
            if i >= int_part.len() {
                exponent -= 4;
            }
        } else if i < int_part.len() {
            exponent += 4;
        }
    }
    let value = mantissa as f64 * 2f64.powi(exponent.clamp(-2000, 2000) as i32);
    if value.is_infinite() || (value == 0.0 && nonzero) {
        return None; // ERANGE
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_double_matches_strtod() {
        assert_eq!(swift_double("7"), Some(7.0));
        assert_eq!(swift_double("+1.5"), Some(1.5));
        assert_eq!(swift_double("-.5"), Some(-0.5));
        assert_eq!(swift_double("5."), Some(5.0));
        assert_eq!(swift_double("1e3"), Some(1000.0));
        assert_eq!(swift_double("INF"), Some(f64::INFINITY));
        assert_eq!(swift_double("-infinity"), Some(f64::NEG_INFINITY));
        assert!(swift_double("nan").unwrap().is_nan());
        assert!(swift_double("nan(0x1)").unwrap().is_nan());
        assert_eq!(swift_double("0x10"), Some(16.0));
        assert_eq!(swift_double("0x1.8p1"), Some(3.0));
        assert_eq!(swift_double("5\0junk"), Some(5.0));
        for bad in [
            "", " 5", "5 ", "abc", ".", "1e", "e5", "1e999", "1e-400", "0x", "0xg", "1_000",
        ] {
            assert_eq!(swift_double(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn numbers_and_ints_read_like_swift() {
        let obj: Object = serde_json::from_str(
            r#"{"a":"x","b":" 4 ","c":2.5,"d":3.0,"e":"7","f":1e15,"g":"\n4","h":true}"#,
        )
        .unwrap();
        // An unparseable string moves on to the next key; a number stops the search.
        assert_eq!(number(&obj, &["a", "b"]), Some(4.0));
        assert_eq!(number(&obj, &["g", "c"]), Some(2.5));
        assert_eq!(number(&obj, &["h"]), None);
        assert_eq!(int(&obj, &["c", "d"]), Some(3));
        assert_eq!(int(&obj, &["e"]), Some(7));
        assert_eq!(int(&obj, &["f"]), Some(1_000_000_000_000_000));
        assert_eq!(bool(&obj, &["a", "h"]), Some(true));
    }

    #[test]
    fn object_errors_name_the_kind() {
        let err = |code: &str| object(code, "gauge").unwrap_err().to_string();
        assert_eq!(err(" \n "), "This gauge block is empty.");
        assert_eq!(err("{"), "This gauge block isn't valid JSON.");
        assert_eq!(err("[1]"), "A gauge block must be a JSON object.");
    }
}
