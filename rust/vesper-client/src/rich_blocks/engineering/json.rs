//! JSON fence bodies read the way the Swift parsers read them (`JSONValue` and
//! `ChatRichBlockJSON` in VesperCore), so every block reports the same errors and keeps the same
//! leniency.
//!
//! A small parser of its own rather than serde_json's `Value`: Swift decodes a number as an
//! integer whenever it's exactly one (`1.0` and `1e3` included), and nests 512 levels deep where
//! serde_json stops at 128, which a deep flame profile reaches.

use std::collections::BTreeMap;

use super::text::{is_horizontal_space, swift_double, swift_int, trimmed_all};
use crate::rich_blocks::RbError;

pub type Obj = BTreeMap<String, Json>;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Double(f64),
    Str(String),
    Array(Vec<Json>),
    Object(Obj),
}

impl Json {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The string trimmed of whitespace and line breaks; None when it isn't one or is blank.
    pub fn trimmed_string(&self) -> Option<String> {
        let t = trimmed_all(self.as_str()?);
        (!t.is_empty()).then(|| t.to_string())
    }

    pub fn as_object(&self) -> Option<&Obj> {
        match self {
            Json::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(a) => Some(a),
            _ => None,
        }
    }

    /// An int or a finite double as a double (Swift's `doubleVal`).
    pub fn double_val(&self) -> Option<f64> {
        match self {
            Json::Int(n) => Some(*n as f64),
            Json::Double(d) if d.is_finite() => Some(*d),
            _ => None,
        }
    }
}

/// Whether the fence body looks like JSON, for kinds that also accept raw text.
pub fn looks_like_json(code: &str) -> bool {
    trimmed_all(code).starts_with('{')
}

/// The fence body as a JSON object, or the error naming the block.
pub fn object(code: &str, kind: &str) -> Result<Obj, RbError> {
    let trimmed = trimmed_all(code);
    if trimmed.is_empty() {
        return Err(RbError::invalid(format!("This {kind} block is empty.")));
    }
    match parse(trimmed) {
        Some(Json::Object(obj)) => Ok(obj),
        Some(_) => Err(RbError::invalid(format!(
            "A {kind} block must be a JSON object."
        ))),
        None => Err(RbError::invalid(format!(
            "This {kind} block isn't valid JSON."
        ))),
    }
}

/// A string field, trimmed; None when missing or blank.
pub fn string(obj: &Obj, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Json::trimmed_string))
}

/// A number field from an int, double or numeric string.
pub fn number(obj: &Obj, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Json::Int(n) => Some(*n as f64),
        Json::Double(d) => Some(*d),
        Json::Str(s) => swift_double(s.trim_matches(is_horizontal_space)),
        _ => None,
    })
}

/// An integer field from an int, a whole double or a numeric string.
pub fn int(obj: &Obj, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Json::Int(n) => Some(*n),
        Json::Double(d) if d.round() == *d && d.abs() < 1e15 => Some(*d as i64),
        Json::Str(s) => swift_int(s.trim_matches(is_horizontal_space)),
        _ => None,
    })
}

/// A boolean field.
pub fn boolean(obj: &Obj, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| match obj.get(*k)? {
        Json::Bool(b) => Some(*b),
        _ => None,
    })
}

/// An array of objects, skipping anything else.
pub fn objects<'a>(obj: &'a Obj, keys: &[&str]) -> Vec<&'a Obj> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Json::as_array))
        .map(|items| items.iter().filter_map(Json::as_object).collect())
        .unwrap_or_default()
}

// MARK: Encoding

/// The value as `JSONEncoder` writes it: compact, `/` escaped. Keys are sorted (Swift's order
/// is a dictionary's, so unspecified).
pub fn encode(value: &Json) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

fn write_value(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(n) => out.push_str(&n.to_string()),
        Json::Double(d) => out.push_str(&swift_double_description(*d)),
        Json::Str(s) => write_string(s, out),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Json::Object(obj) => {
            out.push('{');
            for (i, (key, item)) in obj.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_value(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Swift's `Double.description`: the shortest digits that read back, in exponent form below
/// 1e-4 or from 2^54 up ("1e-05", "1.5e+300"), else decimal with at least one fraction digit.
pub fn swift_double_description(d: f64) -> String {
    if d.is_nan() {
        return "nan".into();
    }
    if d.is_infinite() {
        return if d > 0.0 { "inf" } else { "-inf" }.into();
    }
    let a = d.abs();
    if a != 0.0 && (a < 1e-4 || a >= 18_014_398_509_481_984.0) {
        let s = format!("{d:e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let (sign, digits) = match exp.strip_prefix('-') {
            Some(digits) => ('-', digits),
            None => ('+', exp),
        };
        return format!("{mantissa}e{sign}{digits:0>2}");
    }
    let s = format!("{d}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

// MARK: Parsing

/// Swift's JSON parser nests this deep before giving up.
const MAX_DEPTH: usize = 512;

/// Parses one JSON value filling the whole text (whitespace around it allowed); None when it
/// isn't valid JSON.
pub fn parse(text: &str) -> Option<Json> {
    let mut p = Parser {
        bytes: text.as_bytes(),
        text,
        pos: 0,
    };
    p.skip_ws();
    let value = p.value(0)?;
    p.skip_ws();
    (p.pos == p.bytes.len()).then_some(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.pos) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, literal: &str) -> Option<()> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Some(())
        } else {
            None
        }
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_DEPTH {
            return None;
        }
        match *self.bytes.get(self.pos)? {
            b'n' => self.eat("null").map(|_| Json::Null),
            b't' => self.eat("true").map(|_| Json::Bool(true)),
            b'f' => self.eat("false").map(|_| Json::Bool(false)),
            b'"' => self.string().map(Json::Str),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.skip_ws();
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                    return Some(Json::Array(items));
                }
                loop {
                    self.skip_ws();
                    items.push(self.value(depth + 1)?);
                    self.skip_ws();
                    match *self.bytes.get(self.pos)? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(Json::Array(items));
                        }
                        _ => return None,
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut obj = Obj::new();
                self.skip_ws();
                if self.bytes.get(self.pos) == Some(&b'}') {
                    self.pos += 1;
                    return Some(Json::Object(obj));
                }
                loop {
                    self.skip_ws();
                    if self.bytes.get(self.pos) != Some(&b'"') {
                        return None;
                    }
                    let key = self.string()?;
                    self.skip_ws();
                    if self.bytes.get(self.pos) != Some(&b':') {
                        return None;
                    }
                    self.pos += 1;
                    self.skip_ws();
                    let value = self.value(depth + 1)?;
                    obj.insert(key, value);
                    self.skip_ws();
                    match *self.bytes.get(self.pos)? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(Json::Object(obj));
                        }
                        _ => return None,
                    }
                }
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn string(&mut self) -> Option<String> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            out.push_str(&self.text[start..self.pos]);
            match *self.bytes.get(self.pos)? {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let c = if (0xD800..0xDC00).contains(&hi) {
                                self.eat("\\u")?;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return None;
                                }
                                char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))?
                            } else {
                                char::from_u32(hi)?
                            };
                            out.push(c);
                        }
                        _ => return None,
                    }
                }
                // An unescaped control character.
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.pos..self.pos + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.pos;
        let digits = |p: &mut Self| {
            let s = p.pos;
            while p.bytes.get(p.pos).is_some_and(u8::is_ascii_digit) {
                p.pos += 1;
            }
            p.pos > s
        };
        if self.bytes[self.pos] == b'-' {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                digits(self);
            }
            _ => return None,
        }
        let mut integral = true;
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            integral = false;
            if !digits(self) {
                return None;
            }
        }
        if let Some(b'e' | b'E') = self.bytes.get(self.pos) {
            self.pos += 1;
            integral = false;
            if let Some(b'+' | b'-') = self.bytes.get(self.pos) {
                self.pos += 1;
            }
            if !digits(self) {
                return None;
            }
        }
        let literal = &self.text[start..self.pos];
        if integral && let Ok(n) = literal.parse::<i64>() {
            return Some(Json::Int(n));
        }
        let d: f64 = literal.parse().ok()?;
        if !d.is_finite() {
            return None;
        }
        // Swift decodes any number that's exactly an Int as one.
        if d.fract() == 0.0
            && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&d)
        {
            return Some(Json::Int(d as i64));
        }
        Some(Json::Double(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_decode_like_swift() {
        assert_eq!(parse("1.0"), Some(Json::Int(1)));
        assert_eq!(parse("1e3"), Some(Json::Int(1000)));
        assert_eq!(parse("1.5"), Some(Json::Double(1.5)));
        assert_eq!(parse("9223372036854775807"), Some(Json::Int(i64::MAX)));
        assert_eq!(parse("1e300"), Some(Json::Double(1e300)));
        assert_eq!(parse("1e400"), None);
        assert_eq!(parse("01"), None);
        assert_eq!(parse("[1,]"), None);
    }

    #[test]
    fn strings_and_nesting() {
        assert_eq!(
            parse(r#" {"a":"é😀\n"} "#),
            Some(Json::Object(Obj::from([(
                "a".into(),
                Json::Str("é😀\n".into())
            )])))
        );
        assert_eq!(parse("\"a\u{1}\""), None);
        let deep = "[".repeat(300) + &"]".repeat(300);
        assert!(parse(&deep).is_some());
        let too_deep = "[".repeat(600) + &"]".repeat(600);
        assert!(parse(&too_deep).is_none());
    }

    #[test]
    fn objects_report_the_kind() {
        assert_eq!(
            object("  ", "run").unwrap_err().to_string(),
            "This run block is empty."
        );
        assert_eq!(
            object("{", "run").unwrap_err().to_string(),
            "This run block isn't valid JSON."
        );
        assert_eq!(
            object("[1]", "run").unwrap_err().to_string(),
            "A run block must be a JSON object."
        );
    }

    #[test]
    fn encodes_like_json_encoder() {
        let v = parse(r#"{"b":[1,2.5,"a/b"],"a":null}"#).unwrap();
        assert_eq!(encode(&v), r#"{"a":null,"b":[1,2.5,"a\/b"]}"#);
        assert_eq!(swift_double_description(1e-5), "1e-05");
        assert_eq!(swift_double_description(1.5e300), "1.5e+300");
        assert_eq!(swift_double_description(0.1), "0.1");
    }
}
