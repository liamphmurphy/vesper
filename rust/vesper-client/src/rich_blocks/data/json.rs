//! Shared JSON, string, and number-formatting helpers matching the Swift `JSONValue` accessors
//! and `ChatChartSpec.compactNumber` used by the data & productivity blocks.

use serde_json::{Map, Value};

use crate::rich_blocks::RbError;

pub type Object = Map<String, Value>;

/// Parse a fence body as a JSON object, or return `"This {kind} block isn't valid JSON."`.
pub fn object(code: &str, kind: &str) -> Result<Object, RbError> {
    match serde_json::from_str::<Value>(code) {
        Ok(Value::Object(obj)) => Ok(obj),
        _ => Err(RbError::invalid(format!(
            "This {kind} block isn't valid JSON."
        ))),
    }
}

/// Trimmed of Swift's `.whitespacesAndNewlines` (Unicode White_Space).
pub fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// `trimmedString`: a JSON string trimmed of whitespace and line breaks; `None` if blank.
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
pub fn bool_val(value: Option<&Value>) -> Option<bool> {
    value?.as_bool()
}

/// Everything after the first whitespace run in a fence info string (`"json-tree Payload"` -> `Some("Payload")`).
pub fn info_rest(info: Option<&str>) -> Option<String> {
    let t = trim(info?);
    let sp = t.find(char::is_whitespace)?;
    let rest = trim(&t[sp..]);
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Compact number representation matching `ChatChartSpec.compactNumber`:
/// `1K`, `2.5M`, `1.25B`, `3T`, or up to 4 significant digits below 1,000.
pub fn compact_number(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_string();
    }
    let abs_val = value.abs();
    const SCALES: &[(f64, &str)] = &[(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    for &(limit, suffix) in SCALES {
        if abs_val >= limit {
            let scaled = round_to_precision(value / limit, 3);
            return format!("{}{suffix}", format_clean_number(scaled));
        }
    }
    let rounded = round_to_precision(value, 4);
    format_clean_number(rounded)
}

fn round_to_precision(value: f64, significant_digits: i32) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let magnitude = value.abs().log10().floor();
    let factor = 10.0_f64.powf(f64::from(significant_digits - 1) - magnitude);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Matches Swift's `formatCleanNumber` (`%.12g` with integer fast-path and `-0` -> `0`).
fn format_clean_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.round() == value && value.abs() < 1e15 {
        return (value as i64).to_string();
    }
    // Format with 12 significant digits (matching `%.12g`), trimming trailing fractional zeros.
    let abs_val = value.abs();
    let exp = abs_val.log10().floor() as i32;
    let s = if (-4..12).contains(&exp) {
        let decimals = (11 - exp).max(0) as usize;
        let raw = format!("{value:.decimals$}");
        trim_trailing_zeros(raw)
    } else {
        let raw = format!("{value:.11e}");
        if let Some((mantissa, exponent)) = raw.split_once('e') {
            let trimmed_m = trim_trailing_zeros(mantissa.to_string());
            let exp_num: i32 = exponent.parse().unwrap_or(0);
            if exp_num >= 0 {
                format!("{trimmed_m}e+{exp_num:02}")
            } else {
                format!("{trimmed_m}e-{:02}", -exp_num)
            }
        } else {
            raw
        }
    };
    if s == "-0" { "0".to_string() } else { s }
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

/// Formats a `serde_json::Number` the same way Swift's `JSONValue` does:
/// integers with `String(i)`, floats with `ChatChartSpec.compactNumber(d)`.
pub fn format_json_number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(u) = n.as_u64() {
        u.to_string()
    } else if let Some(d) = n.as_f64() {
        compact_number(d)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_number_matches_swift() {
        assert_eq!(compact_number(0.0), "0");
        assert_eq!(compact_number(-0.0), "0");
        assert_eq!(compact_number(42.0), "42");
        assert_eq!(compact_number(120.5), "120.5");
        assert_eq!(compact_number(1.23), "1.23");
        assert_eq!(compact_number(1_000.0), "1K");
        assert_eq!(compact_number(1_500.5), "1.5K");
        assert_eq!(compact_number(2_500_000.0), "2.5M");
        assert_eq!(compact_number(1_250_000_000.0), "1.25B");
        assert_eq!(compact_number(3_000_000_000_000.0), "3T");
        assert_eq!(compact_number(-42.5), "-42.5");
        assert_eq!(compact_number(f64::NAN), "—");
        assert_eq!(compact_number(f64::INFINITY), "—");
    }

    #[test]
    fn info_rest_extracts_trailing_text() {
        assert_eq!(info_rest(None), None);
        assert_eq!(info_rest(Some("json-tree")), None);
        assert_eq!(info_rest(Some("json-tree   ")), None);
        assert_eq!(
            info_rest(Some("json-tree Payload")),
            Some("Payload".to_string())
        );
        assert_eq!(
            info_rest(Some("  details   Show more info  ")),
            Some("Show more info".to_string())
        );
    }
}
