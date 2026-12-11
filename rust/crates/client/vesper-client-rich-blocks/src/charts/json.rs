//! JSON and number-formatting helpers shared by `chart`, `stats`, and `map`.

use serde_json::{Map, Value};

pub type Object = Map<String, Value>;

/// Trimmed of Swift's `.whitespacesAndNewlines`, which is Unicode White_Space.
pub fn trim(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// A JSON string trimmed of whitespace and line breaks; `None` if not a string or blank.
pub fn trimmed_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let t = trim(s);
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    }
}

/// A finite JSON number; strings and booleans don't count.
pub fn double(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|d| d.is_finite())
}

/// Mirrors Swift's `ChatChartSpec.stringifyJSON(_:)`.
pub fn stringify_json(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(d) = n.as_f64() {
                format_clean_number(d)
            } else {
                n.to_string()
            }
        }
        Value::Bool(b) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        Value::Null => "null".into(),
        Value::Array(arr) => arr.iter().map(stringify_json).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// Mirrors Swift's `ChatChartSpec.roundToPrecision(_:significantDigits:)`.
pub fn round_to_precision(value: f64, significant_digits: i32) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let magnitude = value.abs().log10().floor();
    let factor = 10_f64.powf(f64::from(significant_digits - 1) - magnitude);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Mirrors Swift's `ChatChartSpec.formatCleanNumber(_:)` (which uses `String(format: "%.12g", value)`).
pub fn format_clean_number(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".into()
        } else {
            "inf".into()
        };
    }
    if value.round() == value && value.abs() < 1e15 {
        return (value as i64).to_string();
    }
    let s = format_g12(value);
    if s == "-0" { "0".into() } else { s }
}

/// Formats a finite non-zero `f64` matching C's `printf("%.12g", value)`.
fn format_g12(value: f64) -> String {
    let negative = value.is_sign_negative();
    let abs = value.abs();
    // 12 significant digits => 11 digits after the decimal point in scientific notation.
    let sci = format!("{abs:.11e}");
    let (mantissa, exp_str) = sci.split_once('e').expect("scientific format has 'e'");
    let exp: i32 = exp_str.parse().expect("exponent is an integer");
    let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    let sign = if negative { "-" } else { "" };

    if !(-4..12).contains(&exp) {
        let mut frac = digits[1..].trim_end_matches('0').to_string();
        if !frac.is_empty() {
            frac.insert(0, '.');
        }
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let exp_abs = exp.unsigned_abs();
        return format!("{sign}{}{frac}e{exp_sign}{exp_abs:02}", &digits[..1]);
    }

    let body = if exp >= 0 {
        let split = (exp as usize) + 1;
        if split >= digits.len() {
            let zeros = "0".repeat(split - digits.len());
            format!("{digits}{zeros}")
        } else {
            let frac = digits[split..].trim_end_matches('0');
            if frac.is_empty() {
                digits[..split].to_string()
            } else {
                format!("{}.{frac}", &digits[..split])
            }
        }
    } else {
        let leading_zeros = "0".repeat((-exp - 1) as usize);
        let frac = format!("{leading_zeros}{digits}");
        let trimmed = frac.trim_end_matches('0');
        if trimmed.is_empty() {
            "0".to_string()
        } else {
            format!("0.{trimmed}")
        }
    };

    format!("{sign}{body}")
}

/// Compact representation from 1,000 up: `1K`, `2.5M`, `1.25B`, `3T`.
pub fn compact_number(value: f64) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    let abs_val = value.abs();
    const SCALES: [(f64, &str); 4] = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")];
    for (limit, suffix) in SCALES {
        if abs_val >= limit {
            let scaled = round_to_precision(value / limit, 3);
            return format!("{}{suffix}", format_clean_number(scaled));
        }
    }
    let rounded = round_to_precision(value, 4);
    format_clean_number(rounded)
}

/// Formats a value string with its unit: currency symbols lead (after `-`), `%`/`°` attach
/// directly, others follow with a space.
pub fn with_unit(value: &str, unit: Option<&str>) -> String {
    let Some(unit) = unit.filter(|u| !u.is_empty()) else {
        return value.to_string();
    };
    if matches!(unit, "$" | "€" | "£" | "¥") {
        if let Some(rest) = value.strip_prefix('-') {
            return format!("-{unit}{rest}");
        }
        return format!("{unit}{value}");
    }
    if unit.starts_with('%') || unit.starts_with('°') {
        return format!("{value}{unit}");
    }
    format!("{value} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_and_units_like_swift() {
        assert_eq!(compact_number(0.0), "0");
        assert_eq!(compact_number(-0.0), "0");
        assert_eq!(compact_number(1_000.0), "1K");
        assert_eq!(compact_number(2_500_000.0), "2.5M");
        assert_eq!(compact_number(1_250_000_000.0), "1.25B");
        assert_eq!(compact_number(3_000_000_000_000.0), "3T");
        assert_eq!(compact_number(0.25), "0.25");
        assert_eq!(compact_number(f64::NAN), "—");
        assert_eq!(compact_number(f64::INFINITY), "—");

        assert_eq!(format_clean_number(0.0001), "0.0001");
        assert_eq!(format_clean_number(0.00001), "1e-05");
        assert_eq!(format_clean_number(1e15), "1e+15");
        assert_eq!(format_clean_number(12.34), "12.34");
        assert_eq!(format_clean_number(-12.5), "-12.5");

        assert_eq!(with_unit("-12", Some("$")), "-$12");
        assert_eq!(with_unit("12", Some("€")), "€12");
        assert_eq!(with_unit("98.5", Some("%")), "98.5%");
        assert_eq!(with_unit("22", Some("°C")), "22°C");
        assert_eq!(with_unit("42", Some("ms")), "42 ms");
        assert_eq!(with_unit("42", None), "42");
        assert_eq!(with_unit("42", Some("")), "42");
    }
}
