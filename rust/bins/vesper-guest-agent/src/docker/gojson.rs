//! The slice of Go's `encoding/json`, `strconv` and `strings` the guard
//! leans on, reproduced byte for byte. The guard's decisions and error bodies
//! are part of its contract with the Go agent it replaces, and dockerd itself
//! decodes with `encoding/json`, so "close enough" JSON would open gaps:
//!
//! - [`decode_strict_object`] is `decodeStrictJSONObject`: `json.Decoder.Token`
//!   driven, refusing case-insensitive duplicate keys and nesting past 64, with
//!   Go's error texts.
//! - [`unmarshal`] is `json.Unmarshal` into `any` for Engine replies:
//!   duplicates allowed (kept in document order, last wins on lookup).
//! - [`marshal`] is `json.Marshal`: sorted keys, HTML-safe escapes, Go's float
//!   formatting, and an empty decoded array written as `null` (Go decodes `[]`
//!   into a nil `[]any`).
//!
//! Go's `map[string]any` has no order and the guard ranges over some of them
//! (sysctls, endpoints); [`Object`] keeps document order, so where Go would
//! pick at random this port picks the first key in the request.

use std::fmt::Write as _;

/// A decoded JSON value: Go's `any` after `json.Unmarshal`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// Go decodes every number into a `float64`.
    Number(f64),
    String(String),
    /// Go decodes `[]` to a nil slice, which marshals as `null`; an empty
    /// `Array` does the same.
    Array(Vec<Value>),
    Object(Object),
}

impl Value {
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The name Go's `UnmarshalTypeError` gives this kind of JSON value.
    fn kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::String(s.to_owned())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::String(s)
    }
}

impl From<Object> for Value {
    fn from(o: Object) -> Value {
        Value::Object(o)
    }
}

/// A JSON object in document order. Objects from [`decode_strict_object`]
/// never repeat a key; ones from [`unmarshal`] may, and then behave like the
/// Go map they stand for (the last one wins).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Object(Vec<(String, Value)>);

impl Object {
    pub fn new() -> Object {
        Object(Vec::new())
    }

    /// Sets `key` the way a Go map assignment does.
    pub fn insert(&mut self, key: impl Into<String>, value: Value) {
        let key = key.into();
        self.0.retain(|(k, _)| *k != key);
        self.0.push((key, value));
    }

    /// `m[key]`: an exact lookup, the last duplicate winning.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `foldLookup`: an exact key first, then the first key equal under
    /// Unicode case folding (Go ranges a map here, so its pick among several
    /// folded matches is random; document order makes ours stable).
    pub fn fold_lookup(&self, key: &str) -> Option<&Value> {
        self.get(key).or_else(|| {
            self.0
                .iter()
                .find(|(k, _)| equal_fold(k, key))
                .map(|(_, v)| v)
        })
    }

    /// How `encoding/json` fills a struct field: every key that names it,
    /// exactly or under folding, overwrites it, so the last one counts.
    pub fn field(&self, name: &str) -> Option<&Value> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == name || equal_fold(k, name))
            .map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
}

impl FromIterator<(String, Value)> for Object {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Object {
        let mut o = Object::new();
        for (k, v) in iter {
            o.insert(k, v);
        }
        o
    }
}

/// `foldGet` on a possibly nil map.
pub fn fold_get<'a>(m: Option<&'a Object>, key: &str) -> Option<&'a Value> {
    m.and_then(|m| m.fold_lookup(key))
}

/// `asMap(foldGet(m, key))`.
pub fn fold_map<'a>(m: Option<&'a Object>, key: &str) -> Option<&'a Object> {
    fold_get(m, key).and_then(Value::as_object)
}

/// `asList(foldGet(m, key))`.
pub fn fold_list<'a>(m: Option<&'a Object>, key: &str) -> &'a [Value] {
    fold_get(m, key).and_then(Value::as_array).unwrap_or(&[])
}

/// `foldGet(m, key).(string)` with the zero value on a miss.
pub fn fold_str<'a>(m: Option<&'a Object>, key: &str) -> &'a str {
    fold_get(m, key).and_then(Value::as_str).unwrap_or("")
}

/// `foldGet(m, key).(bool)` with the zero value on a miss.
pub fn fold_bool(m: Option<&Object>, key: &str) -> bool {
    fold_get(m, key).and_then(Value::as_bool).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Unicode helpers matching Go's strings package.

/// Go's `unicode.ToLower` for one rune (its simple mapping).
fn go_to_lower(c: char) -> char {
    if c == '\u{130}' {
        // Rust's full mapping gives "i̇"; Go's simple mapping gives 'i'.
        return 'i';
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn single_upper(c: char) -> char {
    let mut u = c.to_uppercase();
    match (u.next(), u.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// A representative of `c`'s `unicode.SimpleFold` orbit: two runes fold
/// together in Go exactly when these agree (dotless ı is alone in Go's
/// tables but upper-cases to I here, so it keeps itself).
fn fold_key(c: char) -> char {
    if c == '\u{131}' || c == '\u{130}' {
        return c;
    }
    let lower = single_upper(c).to_lowercase();
    let mut l = lower;
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// Go's `strings.EqualFold`.
pub fn equal_fold(a: &str, b: &str) -> bool {
    let mut ai = a.chars();
    let mut bi = b.chars();
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                if x != y && fold_key(x) != fold_key(y) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Go's `strings.ToLower`.
pub fn go_lower(s: &str) -> String {
    s.chars().map(go_to_lower).collect()
}

/// Decodes one rune the way Go's `utf8.DecodeRune` does: an invalid or
/// truncated sequence is one byte long and yields `None`.
pub fn decode_rune(b: &[u8]) -> (Option<char>, usize) {
    let Some(&b0) = b.first() else {
        return (None, 0);
    };
    if b0 < 0x80 {
        return (Some(char::from(b0)), 1);
    }
    let (n, lo, hi) = match b0 {
        0xC2..=0xDF => (2, 0x80, 0xBF),
        0xE0 => (3, 0xA0, 0xBF),
        0xE1..=0xEC | 0xEE..=0xEF => (3, 0x80, 0xBF),
        0xED => (3, 0x80, 0x9F),
        0xF0 => (4, 0x90, 0xBF),
        0xF1..=0xF3 => (4, 0x80, 0xBF),
        0xF4 => (4, 0x80, 0x8F),
        _ => return (None, 1),
    };
    if b.len() < n {
        return (None, 1);
    }
    let b1 = b[1];
    if b1 < lo || b1 > hi {
        return (None, 1);
    }
    for &cont in &b[2..n] {
        if !(0x80..=0xBF).contains(&cont) {
            return (None, 1);
        }
    }
    match std::str::from_utf8(&b[..n]) {
        Ok(s) => (s.chars().next(), n),
        Err(_) => (None, 1),
    }
}

/// Go's `unicode.IsSpace`.
fn go_is_space(c: char) -> bool {
    c.is_whitespace()
}

/// Whether `bytes.TrimSpace(b)` is empty.
pub fn is_blank(b: &[u8]) -> bool {
    let mut i = 0;
    while i < b.len() {
        match decode_rune(&b[i..]) {
            (Some(c), n) if go_is_space(c) => i += n,
            _ => return false,
        }
    }
    true
}

/// `strings.TrimSpace` over bytes.
pub fn trim_space(b: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < b.len() {
        match decode_rune(&b[start..]) {
            (Some(c), n) if go_is_space(c) => start += n,
            _ => break,
        }
    }
    let mut end = b.len();
    while end > start {
        // Walk back to the start of the last rune.
        let mut s = end - 1;
        while s > start && end - s < 4 && (b[s] & 0xC0) == 0x80 {
            s -= 1;
        }
        match decode_rune(&b[s..end]) {
            (Some(c), n) if n == end - s && go_is_space(c) => end = s,
            _ => break,
        }
    }
    &b[start..end]
}

/// Go's `unicode.IsPrint`, approximated without general-category tables:
/// controls, separators other than ' ', format characters, private use and
/// noncharacters are unprintable. Unassigned code points (also unprintable in
/// Go) are treated as printable.
fn go_is_print(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let u = u32::from(c);
    let format = matches!(u,
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F);
    let private = matches!(u, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD);
    let nonchar = (u & 0xFFFE) == 0xFFFE || (0xFDD0..=0xFDEF).contains(&u);
    !(format || private || nonchar)
}

fn quote_rune_into(out: &mut String, c: char, quote: char) {
    match c {
        '\x07' => out.push_str("\\a"),
        '\x08' => out.push_str("\\b"),
        '\x0c' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\x0b' => out.push_str("\\v"),
        '\\' => out.push_str("\\\\"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if go_is_print(c) => out.push(c),
        c if u32::from(c) < 0x20 || c == '\x7f' => {
            let _ = write!(out, "\\x{:02x}", u32::from(c));
        }
        c if u32::from(c) < 0x10000 => {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        }
        c => {
            let _ = write!(out, "\\U{:08x}", u32::from(c));
        }
    }
}

/// Go's `strconv.Quote` (what `%q` prints for a string), over raw bytes.
pub fn go_quote(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len() + 2);
    out.push('"');
    let mut i = 0;
    while i < b.len() {
        match decode_rune(&b[i..]) {
            (Some(c), n) => {
                quote_rune_into(&mut out, c, '"');
                i += n;
            }
            (None, n) => {
                let _ = write!(out, "\\x{:02x}", b[i]);
                i += n.max(1);
            }
        }
    }
    out.push('"');
    out
}

/// `encoding/json`'s `quoteChar`: how a syntax error names a byte.
fn quote_char(c: u8) -> String {
    match c {
        b'\'' => "'\\''".to_owned(),
        b'"' => "'\"'".to_owned(),
        _ => {
            let mut s = String::from("'");
            quote_rune_into(&mut s, char::from(c), '"');
            s.push('\'');
            s
        }
    }
}

// ---------------------------------------------------------------------------
// Float formatting (strconv.FormatFloat with precision -1).

/// The shortest round-tripping decimal digits of |f| and the decimal point
/// position: |f| = 0.d1d2d3... × 10^dp.
fn shortest_digits(f: f64) -> (String, i32) {
    let s = format!("{:e}", f.abs());
    let (mant, exp) = s.split_once('e').unwrap_or((s.as_str(), "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let exp: i32 = exp.parse().unwrap_or(0);
    (digits, exp + 1)
}

fn fmt_f(digits: &str, dp: i32, out: &mut String) {
    let nd = digits.len() as i32;
    if dp <= 0 {
        out.push_str("0.");
        for _ in 0..(-dp) {
            out.push('0');
        }
        out.push_str(digits);
    } else if dp >= nd {
        out.push_str(digits);
        for _ in 0..(dp - nd) {
            out.push('0');
        }
    } else {
        let (a, b) = digits.split_at(dp as usize);
        out.push_str(a);
        out.push('.');
        out.push_str(b);
    }
}

fn fmt_e(digits: &str, dp: i32, out: &mut String) {
    let mut chars = digits.chars();
    if let Some(first) = chars.next() {
        out.push(first);
    }
    let rest = chars.as_str();
    if !rest.is_empty() {
        out.push('.');
        out.push_str(rest);
    }
    let exp = dp - 1;
    out.push('e');
    out.push(if exp < 0 { '-' } else { '+' });
    let _ = write!(out, "{:02}", exp.abs());
}

/// How `json.Marshal` writes a `float64`.
pub fn format_json_float(f: f64) -> String {
    let mut out = String::new();
    if f.is_sign_negative() {
        out.push('-');
    }
    if f == 0.0 {
        out.push('0');
        return out;
    }
    let (digits, dp) = shortest_digits(f);
    let abs = f.abs();
    if !(1e-6..1e21).contains(&abs) {
        let mut e = String::new();
        fmt_e(&digits, dp, &mut e);
        // json cleans up e-09 to e-9.
        let bytes = e.as_bytes();
        let n = bytes.len();
        if n >= 4 && bytes[n - 4] == b'e' && bytes[n - 3] == b'-' && bytes[n - 2] == b'0' {
            e.remove(n - 2);
        }
        out.push_str(&e);
    } else {
        fmt_f(&digits, dp, &mut out);
    }
    out
}

/// How `fmt`'s `%v` writes a `float64` (shortest `%g`).
pub fn format_v_float(f: f64) -> String {
    let mut out = String::new();
    if f.is_sign_negative() {
        out.push('-');
    }
    if f == 0.0 {
        out.push('0');
        return out;
    }
    if f.is_infinite() {
        out.push_str("Inf");
        return out;
    }
    let (digits, dp) = shortest_digits(f);
    let exp = dp - 1;
    if !(-4..6).contains(&exp) {
        fmt_e(&digits, dp, &mut out);
    } else {
        fmt_f(&digits, dp, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------
// Encoding.

/// `json.Marshal(v)`.
pub fn marshal(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_value(v, &mut out);
    out
}

fn write_value(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(f) => out.extend_from_slice(format_json_float(*f).as_bytes()),
        Value::String(s) => write_string(s.as_bytes(), out),
        Value::Array(a) if a.is_empty() => out.extend_from_slice(b"null"),
        Value::Array(a) => {
            out.push(b'[');
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_value(item, out);
            }
            out.push(b']');
        }
        Value::Object(o) => write_object(o, out),
    }
}

fn write_object(o: &Object, out: &mut Vec<u8>) {
    // A Go map: one entry per key (the last), sorted bytewise.
    let mut entries: Vec<(&str, &Value)> = Vec::with_capacity(o.len());
    for (k, v) in o.iter() {
        if let Some(slot) = entries.iter_mut().find(|(ek, _)| *ek == k) {
            slot.1 = v;
        } else {
            entries.push((k, v));
        }
    }
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    out.push(b'{');
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        write_string(k.as_bytes(), out);
        out.push(b':');
        write_value(v, out);
    }
    out.push(b'}');
}

/// A JSON string the way Go's encoder writes one with HTML escaping on:
/// `<`, `>`, `&`, U+2028 and U+2029 escaped, and each invalid UTF-8 byte
/// replaced by a `\ufffd` escape.
pub fn write_string(s: &[u8], out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b < 0x80 {
            match b {
                b'\\' | b'"' => {
                    out.push(b'\\');
                    out.push(b);
                }
                0x08 => out.extend_from_slice(b"\\b"),
                0x0c => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                b'<' | b'>' | b'&' => {
                    out.extend_from_slice(b"\\u00");
                    out.push(HEX[usize::from(b >> 4)]);
                    out.push(HEX[usize::from(b & 0xF)]);
                }
                0x00..=0x1f => {
                    out.extend_from_slice(b"\\u00");
                    out.push(HEX[usize::from(b >> 4)]);
                    out.push(HEX[usize::from(b & 0xF)]);
                }
                _ => out.push(b),
            }
            i += 1;
            continue;
        }
        match decode_rune(&s[i..]) {
            (None, _) => {
                out.extend_from_slice(b"\\ufffd");
                i += 1;
            }
            (Some('\u{2028}'), n) => {
                out.extend_from_slice(b"\\u2028");
                i += n;
            }
            (Some('\u{2029}'), n) => {
                out.extend_from_slice(b"\\u2029");
                i += n;
            }
            (Some(_), n) => {
                out.extend_from_slice(&s[i..i + n]);
                i += n;
            }
        }
    }
    out.push(b'"');
}

// ---------------------------------------------------------------------------
// Scalar scanning shared by both decoders.

/// Why scanning stopped: Go reports running out of input differently from
/// a bad byte, and differently again per API.
enum ScanErr {
    Eof,
    Syntax(String),
}

fn syntax(c: u8, context: &str) -> ScanErr {
    ScanErr::Syntax(format!("invalid character {} {context}", quote_char(c)))
}

fn is_json_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}

/// Scans the scalar starting at `b[*pos]` with `encoding/json`'s scanner and
/// returns its raw bytes. Stops at the first byte that can't continue it.
fn scan_scalar<'a>(b: &'a [u8], pos: &mut usize) -> Result<&'a [u8], ScanErr> {
    let start = *pos;
    let at = |i: usize| b.get(i).copied();
    let Some(c) = at(start) else {
        return Err(ScanErr::Eof);
    };
    let mut i = start;
    match c {
        b'"' => {
            i += 1;
            loop {
                let Some(c) = at(i) else {
                    return Err(ScanErr::Eof);
                };
                match c {
                    b'"' => {
                        i += 1;
                        break;
                    }
                    b'\\' => {
                        i += 1;
                        let Some(e) = at(i) else {
                            return Err(ScanErr::Eof);
                        };
                        match e {
                            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => i += 1,
                            b'u' => {
                                i += 1;
                                for _ in 0..4 {
                                    let Some(h) = at(i) else {
                                        return Err(ScanErr::Eof);
                                    };
                                    if !h.is_ascii_hexdigit() {
                                        return Err(syntax(
                                            h,
                                            "in \\u hexadecimal character escape",
                                        ));
                                    }
                                    i += 1;
                                }
                            }
                            _ => return Err(syntax(e, "in string escape code")),
                        }
                    }
                    c if c < 0x20 => return Err(syntax(c, "in string literal")),
                    _ => i += 1,
                }
            }
        }
        b'-' | b'0'..=b'9' => {
            if c == b'-' {
                i += 1;
                match at(i) {
                    None => return Err(ScanErr::Eof),
                    Some(d) if d.is_ascii_digit() => {}
                    Some(d) => return Err(syntax(d, "in numeric literal")),
                }
            }
            // Integer part: a lone 0 or 1-9 then digits.
            if at(i) == Some(b'0') {
                i += 1;
            } else {
                while at(i).is_some_and(|d| d.is_ascii_digit()) {
                    i += 1;
                }
            }
            if at(i) == Some(b'.') {
                i += 1;
                match at(i) {
                    None => return Err(ScanErr::Eof),
                    Some(d) if d.is_ascii_digit() => {}
                    Some(d) => return Err(syntax(d, "after decimal point in numeric literal")),
                }
                while at(i).is_some_and(|d| d.is_ascii_digit()) {
                    i += 1;
                }
            }
            if matches!(at(i), Some(b'e' | b'E')) {
                i += 1;
                if matches!(at(i), Some(b'+' | b'-')) {
                    i += 1;
                }
                match at(i) {
                    None => return Err(ScanErr::Eof),
                    Some(d) if d.is_ascii_digit() => {}
                    Some(d) => return Err(syntax(d, "in exponent of numeric literal")),
                }
                while at(i).is_some_and(|d| d.is_ascii_digit()) {
                    i += 1;
                }
            }
        }
        b't' | b'f' | b'n' => {
            let (word, name): (&[u8], &str) = match c {
                b't' => (b"true", "true"),
                b'f' => (b"false", "false"),
                _ => (b"null", "null"),
            };
            i += 1;
            for &want in &word[1..] {
                match at(i) {
                    None => return Err(ScanErr::Eof),
                    Some(got) if got == want => i += 1,
                    Some(got) => {
                        let ctx = format!("in literal {name} (expecting {})", quote_char(want));
                        return Err(syntax(got, &ctx));
                    }
                }
            }
        }
        _ => return Err(syntax(c, "looking for beginning of value")),
    }
    *pos = i;
    Ok(&b[start..i])
}

/// Go's `unquote` for a scanned string literal (quotes included): escapes,
/// surrogate pairs, and U+FFFD for each invalid byte or lone surrogate.
fn unquote(lit: &[u8]) -> String {
    let inner = &lit[1..lit.len().saturating_sub(1)];
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    let hex4 = |s: &[u8]| -> Option<u32> {
        if s.len() < 4 {
            return None;
        }
        let txt = std::str::from_utf8(&s[..4]).ok()?;
        u32::from_str_radix(txt, 16).ok()
    };
    while i < inner.len() {
        let c = inner[i];
        if c == b'\\' {
            let e = inner.get(i + 1).copied().unwrap_or(b'\\');
            i += 2;
            match e {
                b'b' => out.push('\x08'),
                b'f' => out.push('\x0c'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let rr = hex4(&inner[i..]).unwrap_or(0xFFFD);
                    i += 4;
                    if (0xD800..0xE000).contains(&rr) {
                        let pair =
                            if inner.get(i) == Some(&b'\\') && inner.get(i + 1) == Some(&b'u') {
                                hex4(&inner[i + 2..])
                            } else {
                                None
                            };
                        match pair {
                            Some(lo)
                                if (0xD800..0xDC00).contains(&rr)
                                    && (0xDC00..0xE000).contains(&lo) =>
                            {
                                let cp = 0x10000 + ((rr - 0xD800) << 10) + (lo - 0xDC00);
                                out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                i += 6;
                            }
                            _ => out.push('\u{FFFD}'),
                        }
                    } else {
                        out.push(char::from_u32(rr).unwrap_or('\u{FFFD}'));
                    }
                }
                other => out.push(char::from(other)),
            }
            continue;
        }
        match decode_rune(&inner[i..]) {
            (Some(ch), n) => {
                out.push(ch);
                i += n;
            }
            (None, _) => {
                out.push('\u{FFFD}');
                i += 1;
            }
        }
    }
    out
}

/// A scanned scalar as Go's decoder stores it in an `any`.
fn scalar_value(lit: &[u8]) -> Result<Value, String> {
    match lit.first() {
        Some(b'"') => Ok(Value::String(unquote(lit))),
        Some(b't') => Ok(Value::Bool(true)),
        Some(b'f') => Ok(Value::Bool(false)),
        Some(b'n') => Ok(Value::Null),
        _ => {
            let txt = String::from_utf8_lossy(lit);
            match txt.parse::<f64>() {
                Ok(f) if f.is_finite() => Ok(Value::Number(f)),
                _ => Err(format!(
                    "json: cannot unmarshal number {txt} into Go value of type float64"
                )),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// decodeStrictJSONObject: json.Decoder.Token semantics.

const MAX_JSON_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokState {
    TopValue,
    ArrayStart,
    ArrayValue,
    ArrayComma,
    ObjectStart,
    ObjectKey,
    ObjectColon,
    ObjectValue,
    ObjectComma,
}

enum Token {
    Delim(u8),
    Scalar(Value),
}

struct TokenDecoder<'a> {
    b: &'a [u8],
    pos: usize,
    state: TokState,
    stack: Vec<TokState>,
}

impl<'a> TokenDecoder<'a> {
    fn peek(&mut self) -> Option<u8> {
        while let Some(&c) = self.b.get(self.pos) {
            if !is_json_space(c) {
                return Some(c);
            }
            self.pos += 1;
        }
        None
    }

    fn more(&mut self) -> bool {
        matches!(self.peek(), Some(c) if c != b']' && c != b'}')
    }

    fn value_allowed(&self) -> bool {
        matches!(
            self.state,
            TokState::TopValue
                | TokState::ArrayStart
                | TokState::ArrayValue
                | TokState::ObjectValue
        )
    }

    fn value_end(&mut self) {
        match self.state {
            TokState::ArrayStart | TokState::ArrayValue => self.state = TokState::ArrayComma,
            TokState::ObjectValue => self.state = TokState::ObjectComma,
            _ => {}
        }
    }

    fn token_error(&self, c: u8) -> String {
        let context = match self.state {
            TokState::TopValue | TokState::ArrayValue | TokState::ObjectValue => {
                " looking for beginning of value"
            }
            // Go's tokenError names no context right after an opening delimiter.
            TokState::ArrayStart | TokState::ObjectStart => "",
            TokState::ArrayComma => " after array element",
            TokState::ObjectKey => " looking for beginning of object key string",
            TokState::ObjectColon => " after object key",
            TokState::ObjectComma => " after object key:value pair",
        };
        format!("invalid character {}{context}", quote_char(c))
    }

    /// `Decoder.Decode` of one scalar: running out mid-value is
    /// io.ErrUnexpectedEOF.
    fn decode_scalar(&mut self) -> Result<Value, String> {
        match scan_scalar(self.b, &mut self.pos) {
            Ok(lit) => scalar_value(lit),
            Err(ScanErr::Eof) => Err("unexpected EOF".to_owned()),
            Err(ScanErr::Syntax(msg)) => Err(msg),
        }
    }

    fn token(&mut self) -> Result<Token, String> {
        loop {
            let Some(c) = self.peek() else {
                return Err("EOF".to_owned());
            };
            match c {
                b'[' | b'{' => {
                    if !self.value_allowed() {
                        return Err(self.token_error(c));
                    }
                    self.pos += 1;
                    self.stack.push(self.state);
                    self.state = if c == b'[' {
                        TokState::ArrayStart
                    } else {
                        TokState::ObjectStart
                    };
                    return Ok(Token::Delim(c));
                }
                b']' => {
                    if self.state != TokState::ArrayStart && self.state != TokState::ArrayComma {
                        return Err(self.token_error(c));
                    }
                    self.pos += 1;
                    self.state = self.stack.pop().unwrap_or(TokState::TopValue);
                    self.value_end();
                    return Ok(Token::Delim(c));
                }
                b'}' => {
                    if self.state != TokState::ObjectStart && self.state != TokState::ObjectComma {
                        return Err(self.token_error(c));
                    }
                    self.pos += 1;
                    self.state = self.stack.pop().unwrap_or(TokState::TopValue);
                    self.value_end();
                    return Ok(Token::Delim(c));
                }
                b':' => {
                    if self.state != TokState::ObjectColon {
                        return Err(self.token_error(c));
                    }
                    self.pos += 1;
                    self.state = TokState::ObjectValue;
                }
                b',' => match self.state {
                    TokState::ArrayComma => {
                        self.pos += 1;
                        self.state = TokState::ArrayValue;
                    }
                    TokState::ObjectComma => {
                        self.pos += 1;
                        self.state = TokState::ObjectKey;
                    }
                    _ => return Err(self.token_error(c)),
                },
                b'"' if self.state == TokState::ObjectStart
                    || self.state == TokState::ObjectKey =>
                {
                    let v = self.decode_scalar()?;
                    self.state = TokState::ObjectColon;
                    return Ok(Token::Scalar(v));
                }
                _ => {
                    if !self.value_allowed() {
                        return Err(self.token_error(c));
                    }
                    let v = self.decode_scalar()?;
                    self.value_end();
                    return Ok(Token::Scalar(v));
                }
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded".to_owned());
        }
        match self.token()? {
            Token::Scalar(v) => Ok(v),
            Token::Delim(b'{') => {
                let mut pairs: Vec<(String, Value)> = Vec::new();
                let mut seen: Vec<String> = Vec::new();
                while self.more() {
                    let key = match self.token()? {
                        Token::Scalar(Value::String(k)) => k,
                        _ => return Err("expected string object key".to_owned()),
                    };
                    let lower = go_lower(&key);
                    if seen.contains(&lower) {
                        return Err(format!(
                            "duplicate JSON key {} (case-insensitive)",
                            go_quote(key.as_bytes())
                        ));
                    }
                    seen.push(lower);
                    let v = self.value(depth + 1)?;
                    pairs.push((key, v));
                }
                match self.token()? {
                    Token::Delim(b'}') => Ok(Value::Object(Object(pairs))),
                    other => Err(format!("expected '}}', got {}", token_text(&other))),
                }
            }
            Token::Delim(_) => {
                let mut items = Vec::new();
                while self.more() {
                    items.push(self.value(depth + 1)?);
                }
                match self.token()? {
                    Token::Delim(b']') => Ok(Value::Array(items)),
                    other => Err(format!("expected ']', got {}", token_text(&other))),
                }
            }
        }
    }
}

/// `%v` of a `json.Token`.
fn token_text(t: &Token) -> String {
    match t {
        Token::Delim(d) => char::from(*d).to_string(),
        Token::Scalar(Value::String(s)) => s.clone(),
        Token::Scalar(Value::Number(f)) => format_v_float(*f),
        Token::Scalar(Value::Bool(b)) => b.to_string(),
        Token::Scalar(_) => "<nil>".to_owned(),
    }
}

/// `decodeStrictJSONObject`: one JSON object, no key repeated (compared
/// lower-cased, as dockerd's case-insensitive decoder would merge them), at
/// most 64 levels deep, nothing after it.
pub fn decode_strict_object(b: &[u8]) -> Result<Object, String> {
    let mut dec = TokenDecoder {
        b,
        pos: 0,
        state: TokState::TopValue,
        stack: Vec::new(),
    };
    let v = dec.value(0)?;
    match dec.token() {
        Err(e) if e == "EOF" => {}
        Err(e) => return Err(e),
        Ok(t) => return Err(format!("unexpected trailing JSON token {}", token_text(&t))),
    }
    match v {
        Value::Object(o) => Ok(o),
        _ => Err("expected JSON object".to_owned()),
    }
}

// ---------------------------------------------------------------------------
// json.Unmarshal into any (Engine replies).

const MAX_UNMARSHAL_DEPTH: usize = 10000;

enum Frame {
    Array(Vec<Value>),
    Object(Vec<(String, Value)>, Option<String>),
}

/// `json.Unmarshal(b, &v)` with `v any`: the whole input must be one value.
/// Iterative, so a hostile depth can't exhaust the stack.
pub fn unmarshal(b: &[u8]) -> Result<Value, String> {
    let eof = || "unexpected end of JSON input".to_owned();
    let msg = |e: ScanErr| match e {
        ScanErr::Eof => "unexpected end of JSON input".to_owned(),
        ScanErr::Syntax(m) => m,
    };
    let mut pos = 0;
    let mut stack: Vec<Frame> = Vec::new();
    let mut number_err: Option<String> = None;
    let skip = |pos: &mut usize| {
        while b.get(*pos).is_some_and(|c| is_json_space(*c)) {
            *pos += 1;
        }
    };
    let result: Value = 'outer: loop {
        // Parse one value start.
        skip(&mut pos);
        let Some(&c) = b.get(pos) else {
            return Err(eof());
        };
        let mut done: Value = match c {
            b'{' => {
                pos += 1;
                skip(&mut pos);
                match b.get(pos) {
                    None => return Err(eof()),
                    Some(b'}') => {
                        pos += 1;
                        Value::Object(Object::new())
                    }
                    Some(b'"') => {
                        let lit = scan_scalar(b, &mut pos).map_err(msg)?;
                        let key = unquote(lit);
                        skip(&mut pos);
                        match b.get(pos) {
                            None => return Err(eof()),
                            Some(b':') => pos += 1,
                            Some(&o) => return Err(msg(syntax(o, "after object key"))),
                        }
                        if stack.len() >= MAX_UNMARSHAL_DEPTH {
                            return Err("exceeded max depth".to_owned());
                        }
                        stack.push(Frame::Object(Vec::new(), Some(key)));
                        continue 'outer;
                    }
                    Some(&o) => {
                        return Err(msg(syntax(o, "looking for beginning of object key string")));
                    }
                }
            }
            b'[' => {
                pos += 1;
                skip(&mut pos);
                match b.get(pos) {
                    None => return Err(eof()),
                    Some(b']') => {
                        pos += 1;
                        Value::Array(Vec::new())
                    }
                    Some(_) => {
                        if stack.len() >= MAX_UNMARSHAL_DEPTH {
                            return Err("exceeded max depth".to_owned());
                        }
                        stack.push(Frame::Array(Vec::new()));
                        continue 'outer;
                    }
                }
            }
            _ => {
                let lit = scan_scalar(b, &mut pos).map_err(msg)?;
                match scalar_value(lit) {
                    Ok(v) => v,
                    Err(e) => {
                        number_err.get_or_insert(e);
                        Value::Null
                    }
                }
            }
        };
        // Attach the finished value to its parents, closing what ends here.
        loop {
            match stack.pop() {
                None => break 'outer done,
                Some(Frame::Array(mut items)) => {
                    items.push(done);
                    skip(&mut pos);
                    match b.get(pos) {
                        None => return Err(eof()),
                        Some(b',') => {
                            pos += 1;
                            stack.push(Frame::Array(items));
                            continue 'outer;
                        }
                        Some(b']') => {
                            pos += 1;
                            done = Value::Array(items);
                        }
                        Some(&o) => return Err(msg(syntax(o, "after array element"))),
                    }
                }
                Some(Frame::Object(mut pairs, key)) => {
                    pairs.push((key.unwrap_or_default(), done));
                    skip(&mut pos);
                    match b.get(pos) {
                        None => return Err(eof()),
                        Some(b',') => {
                            pos += 1;
                            skip(&mut pos);
                            match b.get(pos) {
                                None => return Err(eof()),
                                Some(b'"') => {
                                    let lit = scan_scalar(b, &mut pos).map_err(msg)?;
                                    let key = unquote(lit);
                                    skip(&mut pos);
                                    match b.get(pos) {
                                        None => return Err(eof()),
                                        Some(b':') => pos += 1,
                                        Some(&o) => return Err(msg(syntax(o, "after object key"))),
                                    }
                                    stack.push(Frame::Object(pairs, Some(key)));
                                    continue 'outer;
                                }
                                Some(&o) => {
                                    return Err(msg(syntax(
                                        o,
                                        "looking for beginning of object key string",
                                    )));
                                }
                            }
                        }
                        Some(b'}') => {
                            pos += 1;
                            done = Value::Object(Object(pairs));
                        }
                        Some(&o) => return Err(msg(syntax(o, "after object key:value pair"))),
                    }
                }
            }
        }
    };
    skip(&mut pos);
    if let Some(&c) = b.get(pos) {
        return Err(msg(syntax(c, "after top-level value")));
    }
    match number_err {
        Some(e) => Err(e),
        None => Ok(result),
    }
}

/// The error `json.Unmarshal` gives when `v` can't go into a Go value of
/// type `go_type`.
pub fn type_error(v: &Value, go_type: &str) -> String {
    format!(
        "json: cannot unmarshal {} into Go value of type {go_type}",
        v.kind()
    )
}

/// The error for a struct field of the wrong type.
pub fn field_type_error(v: &Value, field: &str, go_type: &str) -> String {
    format!(
        "json: cannot unmarshal {} into Go struct field .{field} of type {go_type}",
        v.kind()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_floats_like_go() {
        assert_eq!(format_json_float(1e21), "1e+21");
        assert_eq!(format_json_float(1e20), "100000000000000000000");
        assert_eq!(format_json_float(1e-7), "1e-7");
        assert_eq!(format_json_float(0.000001), "0.000001");
        assert_eq!(format_json_float(-0.0), "-0");
        assert_eq!(
            format_json_float(123456789012345678901.0),
            "123456789012345680000"
        );
        assert_eq!(format_json_float(1.5), "1.5");
        assert_eq!(format_v_float(123456789.0), "1.23456789e+08");
        assert_eq!(format_v_float(123456.0), "123456");
        assert_eq!(format_v_float(0.00001), "1e-05");
        assert_eq!(format_v_float(0.0001), "0.0001");
    }

    #[test]
    fn escapes_strings_like_go() {
        let mut out = Vec::new();
        write_string("<&> \u{2028}\x08\x0c\x01".as_bytes(), &mut out);
        assert_eq!(out, br#""\u003c\u0026\u003e \u2028\b\f\u0001""#.to_vec());
        let mut out = Vec::new();
        write_string(b"a\xffb", &mut out);
        assert_eq!(out, br#""a\ufffdb""#.to_vec());
    }

    #[test]
    fn quotes_like_strconv() {
        assert_eq!(
            go_quote(b"\xff \xc2\xa0\xc2\xad\xc3\xa9"),
            r#""\xff \u00a0\u00ad"#.to_owned() + "\u{e9}\""
        );
        assert_eq!(go_quote(b"a\"b"), r#""a\"b""#);
        assert_eq!(go_quote(b"\x7f"), r#""\x7f""#);
    }

    #[test]
    fn folds_like_go() {
        assert!(equal_fold("HostConfig", "hostconfig"));
        assert!(equal_fold("s", "\u{17f}"));
        assert!(equal_fold("k", "\u{212a}"));
        assert!(!equal_fold("i", "\u{131}"));
        assert!(!equal_fold("i", "\u{130}"));
        assert_eq!(go_lower("\u{130}X"), "ix");
    }

    #[test]
    fn strict_decoder_errors_match_go() {
        let cases: &[(&str, &str)] = &[
            (
                r#"{"a":1e400}"#,
                "json: cannot unmarshal number 1e400 into Go value of type float64",
            ),
            (
                r#"{"a":"\x"}"#,
                "invalid character 'x' in string escape code",
            ),
            (
                r#"{"a":"\u12g4"}"#,
                "invalid character 'g' in \\u hexadecimal character escape",
            ),
            (
                "{\"a\":\"\x01\"}",
                "invalid character '\\x01' in string literal",
            ),
            (
                r#"{"a":tru}"#,
                "invalid character '}' in literal true (expecting 'e')",
            ),
            (r#"{"a":-x}"#, "invalid character 'x' in numeric literal"),
            (
                r#"{"a":1.x}"#,
                "invalid character 'x' after decimal point in numeric literal",
            ),
            (
                r#"{"a":1e+x}"#,
                "invalid character 'x' in exponent of numeric literal",
            ),
            (
                r#"{"a":01}"#,
                "invalid character '1' after object key:value pair",
            ),
            (
                "\u{c3}",
                "invalid character 'Ã' looking for beginning of value",
            ),
            (
                r#"{"a":1,"A":2}"#,
                "duplicate JSON key \"A\" (case-insensitive)",
            ),
            (r#"{"a":1"#, "EOF"),
            (r#"{"a":"x"#, "unexpected EOF"),
            ("[]", "expected JSON object"),
            ("{} {}", "unexpected trailing JSON token {"),
            (
                "{} 123456789",
                "unexpected trailing JSON token 1.23456789e+08",
            ),
        ];
        for (input, want) in cases {
            let bytes: Vec<u8> = if *input == "\u{c3}" {
                vec![0xc3]
            } else {
                input.as_bytes().to_vec()
            };
            match decode_strict_object(&bytes) {
                Err(got) => assert_eq!(&got, want, "input {input}"),
                Ok(o) => panic!("input {input} decoded to {o:?}"),
            }
        }
    }

    #[test]
    fn unmarshal_errors_match_go() {
        assert_eq!(
            unmarshal(b"{").err().as_deref(),
            Some("unexpected end of JSON input")
        );
        assert_eq!(
            unmarshal(b"{\"a\":1}x").err().as_deref(),
            Some("invalid character 'x' after top-level value")
        );
        assert_eq!(
            unmarshal(b"x").err().as_deref(),
            Some("invalid character 'x' looking for beginning of value")
        );
        let v = unmarshal(br#"{"a":1,"a":2,"b":[]}"#);
        let o = v.as_ref().ok().and_then(Value::as_object);
        assert_eq!(o.and_then(|o| o.get("a")), Some(&Value::Number(2.0)));
        assert_eq!(
            marshal(&v.unwrap_or(Value::Null)),
            br#"{"a":2,"b":null}"#.to_vec()
        );
    }
}
