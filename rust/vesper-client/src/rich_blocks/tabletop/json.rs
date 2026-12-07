//! The JSON the tabletop parsers read, decoded the way Swift's `JSONValue` decodes it, and the
//! readers they share: `ChatRichBlockJSON`'s (same errors, same trimming) and the loose readers
//! for the shapes personas write (a number where text is expected, a list where a line is).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::rich_blocks::RbError;

/// A JSON object. Sorted by key, which is the order the Swift readers walked (`keys.sorted()`)
/// wherever the order showed.
pub(super) type Obj = BTreeMap<String, Json>;

/// A JSON value as Swift's `JSONValue` decodes it: a number that is a whole value within `Int`
/// (`5`, `5.0`, `1e2`) is an int, anything else a double.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Double(f64),
    Str(String),
    Array(Vec<Json>),
    Object(Obj),
}

impl Json {
    fn from_value(value: Value) -> Json {
        match value {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(b),
            Value::Number(n) => match n.as_i64() {
                Some(i) => Json::Int(i),
                // A u64 past i64::MAX or a float: Swift tries `Int(exactly:)` on the double.
                None => {
                    let d = n.as_f64().unwrap_or(f64::NAN);
                    match exact_int(d) {
                        Some(i) => Json::Int(i),
                        None => Json::Double(d),
                    }
                }
            },
            Value::String(s) => Json::Str(s),
            Value::Array(items) => Json::Array(items.into_iter().map(Json::from_value).collect()),
            Value::Object(map) => Json::Object(
                map.into_iter()
                    .map(|(k, v)| (k, Json::from_value(v)))
                    .collect(),
            ),
        }
    }

    pub(super) fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(super) fn as_object(&self) -> Option<&Obj> {
        match self {
            Json::Object(obj) => Some(obj),
            _ => None,
        }
    }

    /// A string, trimmed of whitespace and newlines; nil when blank (`JSONValue.trimmedString`).
    pub(super) fn trimmed_string(&self) -> Option<String> {
        match self {
            Json::Str(s) => non_empty(s.trim()),
            _ => None,
        }
    }
}

/// `d` as an Int when it is a whole number Int can hold.
fn exact_int(d: f64) -> Option<i64> {
    // 2^63 itself is out of range, so the upper bound is exclusive.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    (d.fract() == 0.0 && (-TWO_63..TWO_63).contains(&d)).then_some(d as i64)
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// Swift's `CharacterSet.whitespaces`: tab and the space separators, but no line breaks. (Rust's
/// `str::trim` is `.whitespacesAndNewlines`.)
pub(super) fn is_space(c: char) -> bool {
    c == '\t'
        || (c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\u{B}' | '\u{C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ))
}

/// Trimmed of `.whitespaces`.
pub(super) fn trim_spaces(s: &str) -> &str {
    s.trim_matches(is_space)
}

// MARK: ChatRichBlockJSON

/// The fence body as a JSON object, or the failure `ChatRichBlockJSON.object` names the block in.
pub(super) fn object(code: &str, kind: &str) -> Result<Obj, RbError> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return Err(RbError::invalid(format!("This {kind} block is empty.")));
    }
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else {
        return Err(RbError::invalid(format!(
            "This {kind} block isn't valid JSON."
        )));
    };
    match Json::from_value(root) {
        Json::Object(obj) => Ok(obj),
        _ => Err(RbError::invalid(format!(
            "A {kind} block must be a JSON object."
        ))),
    }
}

/// Whether the fence body looks like JSON, for kinds that also accept raw text.
pub(super) fn looks_like_json(code: &str) -> bool {
    code.trim().starts_with('{')
}

/// The first of `keys` holding a non-blank string, trimmed.
pub(super) fn string(obj: &Obj, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Json::trimmed_string))
}

/// An integer field from an int, a whole double or a numeric string.
pub(super) fn int(obj: &Obj, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Json::Int(n) => Some(*n),
        Json::Double(d) if d.round() == *d && d.abs() < 1e15 => Some(*d as i64),
        Json::Str(s) => trim_spaces(s).parse().ok(),
        _ => None,
    })
}

pub(super) fn bool(obj: &Obj, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| match obj.get(*k) {
        Some(Json::Bool(b)) => Some(*b),
        _ => None,
    })
}

/// The first of `keys` holding an array: its non-blank strings, trimmed.
pub(super) fn strings(obj: &Obj, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Json::as_array))
        .map(|items| items.iter().filter_map(Json::trimmed_string).collect())
        .unwrap_or_default()
}

/// The first of `keys` holding an array: its objects.
pub(super) fn objects<'a>(obj: &'a Obj, keys: &[&str]) -> Vec<&'a Obj> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Json::as_array))
        .map(|items| items.iter().filter_map(Json::as_object).collect())
        .unwrap_or_default()
}

/// The first present key's value: Swift's `obj["a"] ?? obj["b"]`, where a `null` still counts as
/// present.
pub(super) fn either<'a>(obj: &'a Obj, a: &str, b: &str) -> Option<&'a Json> {
    obj.get(a).or_else(|| obj.get(b))
}

// MARK: Loose readers

/// Text from a string, a number, a list ("a, b") or an object ("Perception +4, Stealth +6").
/// `signed_numbers` prints an object's numbers as clamped bonuses.
pub(super) fn text(value: Option<&Json>, signed_numbers: bool) -> Option<String> {
    match value? {
        Json::Str(s) => non_empty(s.trim()),
        Json::Int(n) => Some(n.to_string()),
        Json::Double(d) => Some(if d.round() == *d && d.abs() < 1e15 {
            (*d as i64).to_string()
        } else {
            swift_double(*d)
        }),
        Json::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| text(Some(item), signed_numbers))
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        Json::Object(obj) => {
            let parts: Vec<String> = obj
                .iter()
                .filter_map(|(key, v)| {
                    let label = upper_first(key);
                    if signed_numbers && let Some(n) = int(obj, &[key]) {
                        let n = super::rules::clamp(n, super::rules::BONUS_RANGE);
                        return Some(format!("{label} {}", super::rules::signed(n)));
                    }
                    text(Some(v), false).map(|t| format!("{label} {t}"))
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        Json::Null | Json::Bool(_) => None,
    }
}

/// The key with its first character uppercased: "perception" → "Perception".
fn upper_first(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The items without case-insensitive repeats, first spelling kept: the cards key chips by their
/// text, and removing one condition removes every spelling of it.
pub(super) fn unique(items: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items
        .into_iter()
        .filter(|s| seen.insert(s.to_lowercase()))
        .collect()
}

/// A double as Swift's `String(d)` prints it: the shortest digits that round-trip, as a decimal
/// ("0.5", "100000.0") unless the number is tiny or past 2^54, then in exponent form ("1e+300",
/// "1e-05"). The blocks show it as written, so it has to match the Swift app's text.
pub(super) fn swift_double(d: f64) -> String {
    if d.is_nan() {
        return "nan".into();
    }
    if d.is_infinite() {
        return if d < 0.0 { "-inf".into() } else { "inf".into() };
    }
    let sign = if d.is_sign_negative() { "-" } else { "" };
    if d == 0.0 {
        return format!("{sign}0.0");
    }
    // `{:e}` is the shortest round-trip form too: "1.5e300", "1e-5".
    let sci = format!("{:e}", d.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // SwiftDtoa writes value = 0.digits × 10^(exp + 1) and switches at decimal exponent -4.
    if exp + 1 < -3 || d.abs() > 18_014_398_509_481_984.0 {
        let mut m = digits[..1].to_string();
        if digits.len() > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        let exp_sign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{m}e{exp_sign}{:02}", exp.abs());
    }
    if exp < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
    }
    let int_len = exp as usize + 1;
    if digits.len() <= int_len {
        format!("{sign}{digits}{}.0", "0".repeat(int_len - digits.len()))
    } else {
        format!("{sign}{}.{}", &digits[..int_len], &digits[int_len..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(src: &str) -> Obj {
        object(src, "statblock").unwrap()
    }

    #[test]
    fn numbers_decode_like_swift_json_value() {
        let o =
            obj(r#"{"a":5,"b":5.0,"c":1e2,"d":1.5,"e":9223372036854775808,"f":1e300,"g":-0.0}"#);
        assert_eq!(o["a"], Json::Int(5));
        assert_eq!(o["b"], Json::Int(5));
        assert_eq!(o["c"], Json::Int(100));
        assert_eq!(o["d"], Json::Double(1.5));
        assert_eq!(o["e"], Json::Double(2f64.powi(63)));
        assert_eq!(o["f"], Json::Double(1e300));
        assert_eq!(o["g"], Json::Int(0));
    }

    #[test]
    fn object_errors_name_the_block() {
        let msg = |r: Result<Obj, RbError>| r.unwrap_err().to_string();
        assert_eq!(
            msg(object(" \n", "handout")),
            "This handout block is empty."
        );
        assert_eq!(
            msg(object("nope", "handout")),
            "This handout block isn't valid JSON."
        );
        assert_eq!(
            msg(object("[1]", "handout")),
            "A handout block must be a JSON object."
        );
    }

    #[test]
    fn doubles_print_like_swift() {
        for (d, s) in [
            (1e300, "1e+300"),
            (1.5e300, "1.5e+300"),
            (0.5, "0.5"),
            (0.125, "0.125"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5, "-2.5"),
            (100000.0, "100000.0"),
            (9.223372036854776e18, "9.223372036854776e+18"),
            (12.25, "12.25"),
        ] {
            assert_eq!(swift_double(d), s, "{d}");
        }
    }

    #[test]
    fn loose_text_reads_every_shape() {
        let o = obj(
            r#"{"s":"  hi ","n":5,"d":14.5,"l":["a",2,null],"o":{"stealth":"+6","perception":1},"b":true}"#,
        );
        assert_eq!(text(o.get("s"), false).as_deref(), Some("hi"));
        assert_eq!(text(o.get("n"), false).as_deref(), Some("5"));
        assert_eq!(text(o.get("d"), false).as_deref(), Some("14.5"));
        assert_eq!(text(o.get("l"), false).as_deref(), Some("a, 2"));
        assert_eq!(
            text(o.get("o"), false).as_deref(),
            Some("Perception 1, Stealth +6")
        );
        assert_eq!(
            text(o.get("o"), true).as_deref(),
            Some("Perception +1, Stealth +6")
        );
        assert_eq!(text(o.get("b"), false), None);
        assert_eq!(text(o.get("missing"), false), None);
    }

    #[test]
    fn spaces_exclude_newlines() {
        assert_eq!(trim_spaces("\t a \u{A0}"), "a");
        assert_eq!(trim_spaces("\n a \n"), "\n a \n");
    }
}
