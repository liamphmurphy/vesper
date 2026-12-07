//! Shared JSON readers, number formatting, language lookup, and UUID validation matching the
//! Swift `JSONValue`, `ChatChartSpec.compactNumber`, `MarkdownSource.language(fromFence:)`, and
//! `ChatFenceParsers.isUUID` helpers.

use serde_json::{Map, Value};

use crate::rich_blocks::RbError;

pub type Object = Map<String, Value>;

/// Parses a JSON object, returning `message` for invalid JSON or a non-object root.
pub fn object(code: &str, message: &str) -> Result<Object, RbError> {
    match serde_json::from_str::<Value>(code) {
        Ok(Value::Object(obj)) => Ok(obj),
        _ => Err(RbError::invalid(message)),
    }
}

/// Trimmed of Swift's `.whitespacesAndNewlines` (Unicode White_Space).
pub fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// A JSON string trimmed of whitespace; `None` if missing, non-string, or blank.
pub fn trimmed_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let t = trim(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

/// A JSON string trimmed of whitespace, preserving `Some("")` when explicitly present and empty.
pub fn string_trimmed(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(trim(s).to_string()),
        _ => None,
    }
}

/// A finite JSON number; strings do not count.
pub fn double(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|d| d.is_finite())
}

/// A JSON boolean.
pub fn bool(value: Option<&Value>) -> Option<bool> {
    value?.as_bool()
}

/// Exact match for `MarkdownSource.language(fromFence:)`.
pub fn language_from_fence(info: &str) -> Option<&'static str> {
    let word = trim(info).split_whitespace().next()?.to_lowercase();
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

/// Exact match for `ChatFenceParsers.isUUID`.
pub fn is_uuid(raw: &str) -> bool {
    let s = trim(raw);
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Exact match for `ChatChartSpec.compactNumber`.
pub fn compact_number(value: f64) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    let abs_val = value.abs();
    const SCALES: &[(f64, &str)] = &[(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    for &(limit, suffix) in SCALES {
        if abs_val >= limit {
            let scaled = round_to_precision(value / limit, 3);
            return format!("{}{}", format_clean_number(scaled), suffix);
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

fn format_clean_number(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.round() == value && value.abs() < 1e15 {
        return (value as i64).to_string();
    }
    format_g12(value)
}

/// Formats a finite non-zero float like C/Swift `%.12g`, mapping `-0` to `0`.
fn format_g12(value: f64) -> String {
    let abs = value.abs();
    let exp = abs.log10().floor() as i32;
    let formatted = if (-4..12).contains(&exp) {
        let frac_digits = (11 - exp).max(0) as usize;
        let s = format!("{value:.frac_digits$}");
        trim_decimal_zeros(s)
    } else {
        let raw = format!("{value:.11e}");
        if let Some((mantissa, exponent)) = raw.split_once('e') {
            let clean_mantissa = trim_decimal_zeros(mantissa.to_string());
            let exp_num: i32 = exponent.parse().unwrap_or(0);
            format!("{clean_mantissa}e{exp_num:+03}")
        } else {
            raw
        }
    };
    if formatted == "-0" {
        "0".into()
    } else {
        formatted
    }
}

fn trim_decimal_zeros(mut s: String) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_number_matches_swift() {
        assert_eq!(compact_number(0.0), "0");
        assert_eq!(compact_number(42.0), "42");
        assert_eq!(compact_number(1200.0), "1.2K");
        assert_eq!(compact_number(2_500_000.0), "2.5M");
        assert_eq!(compact_number(1_250_000_000.0), "1.25B");
        assert_eq!(compact_number(3_000_000_000_000.0), "3T");
        assert_eq!(compact_number(1.23456), "1.235");
        assert_eq!(compact_number(f64::NAN), "—");
    }

    #[test]
    fn uuid_validation_matches_swift() {
        assert!(is_uuid("01a20488-bd7d-7ce0-836c-fdcdea552bb3"));
        assert!(is_uuid("  01A20488-BD7D-7CE0-836C-FDCDEA552BB3 \n"));
        assert!(!is_uuid("01a20488-bd7d-7ce0-836c-fdcdea552bb"));
        assert!(!is_uuid("not-a-uuid"));
        assert!(!is_uuid("01a20488_bd7d_7ce0_836c_fdcdea552bb3"));
    }
}
