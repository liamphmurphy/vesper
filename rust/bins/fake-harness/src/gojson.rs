//! JSON with Go's `encoding/json` semantics, which the fake's output is
//! byte-for-byte compared against:
//!
//! - Maps marshal with sorted keys ([`J::Obj`]); [`J::Ordered`] keeps
//!   insertion order for the few struct-shaped wire messages (go-sdk's
//!   JSON-RPC envelopes).
//! - Strings escape `<`, `>`, `&`, U+2028 and U+2029, and bytes that weren't
//!   valid UTF-8 (carried as [`INVALID_BYTE`]) marshal as the escape `\ufffd`.
//! - Numbers decoded into `any` are float64 ([`J::Float`]); go-sdk decodes
//!   tool results with `UseNumber`, which keeps the literal ([`J::Num`]).
//! - `json.RawMessage` is re-emitted compacted ([`J::Raw`]).
//! - Struct decoding matches field names case-insensitively and fails on a
//!   type mismatch (the typed getters below report that).

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Stands in for one byte of invalid UTF-8 in a Go string: Go keeps the byte
/// and `encoding/json` writes it as the escape `\ufffd`. A noncharacter, so no real
/// input carries it.
pub const INVALID_BYTE: char = '\u{10FFFE}';

/// A JSON value as Go holds it.
#[derive(Clone, Debug, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    /// A Go integer (int, int64) the fake built itself.
    Int(i64),
    /// A float64 (computed, or decoded into `any`).
    Float(f64),
    /// A `json.Number` literal (go-sdk's `UseNumber` decoding).
    Num(String),
    Str(String),
    Arr(Vec<J>),
    /// A Go map: marshals with sorted keys; a repeated key keeps its last value.
    Obj(Vec<(String, J)>),
    /// A Go struct: marshals fields in order.
    Ordered(Vec<(String, J)>),
    /// A `json.RawMessage`, marshaled compacted.
    Raw(String),
}

impl From<&str> for J {
    fn from(s: &str) -> J {
        J::Str(s.to_string())
    }
}
impl From<String> for J {
    fn from(s: String) -> J {
        J::Str(s)
    }
}
impl From<&String> for J {
    fn from(s: &String) -> J {
        J::Str(s.clone())
    }
}
impl From<i64> for J {
    fn from(n: i64) -> J {
        J::Int(n)
    }
}
impl From<i32> for J {
    fn from(n: i32) -> J {
        J::Int(i64::from(n))
    }
}
impl From<usize> for J {
    fn from(n: usize) -> J {
        J::Int(i64::try_from(n).unwrap_or(i64::MAX))
    }
}
impl From<f64> for J {
    fn from(f: f64) -> J {
        J::Float(f)
    }
}
impl From<bool> for J {
    fn from(b: bool) -> J {
        J::Bool(b)
    }
}
impl From<Vec<J>> for J {
    fn from(v: Vec<J>) -> J {
        J::Arr(v)
    }
}
impl From<Vec<String>> for J {
    fn from(v: Vec<String>) -> J {
        J::Arr(v.into_iter().map(J::Str).collect())
    }
}
impl From<Vec<&str>> for J {
    fn from(v: Vec<&str>) -> J {
        J::Arr(v.into_iter().map(J::from).collect())
    }
}

/// Builds a Go `map[string]any`.
pub fn obj<const N: usize>(pairs: [(&str, J); N]) -> J {
    J::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Builds a struct-ordered object.
pub fn ordered<const N: usize>(pairs: [(&str, J); N]) -> J {
    J::Ordered(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

impl J {
    /// `m[key]` on a Go map: the last value under exactly `key`.
    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(kv) | J::Ordered(kv) => kv.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The field a Go struct decode would fill for `key`: an exact match,
    /// else a case-insensitive one.
    pub fn field(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(kv) | J::Ordered(kv) => kv
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .or_else(|| kv.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets `m[key] = v`.
    pub fn set(&mut self, key: &str, v: J) {
        if let J::Obj(kv) | J::Ordered(kv) = self {
            kv.retain(|(k, _)| k != key);
            kv.push((key.to_string(), v));
        }
    }

    /// `delete(m, key)`.
    pub fn remove(&mut self, key: &str) {
        if let J::Obj(kv) | J::Ordered(kv) = self {
            kv.retain(|(k, _)| k != key);
        }
    }

    /// `v.(string)`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `v.(float64)` on a value decoded into `any`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            J::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// `v.(bool)`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            J::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// `v.([]any)`.
    pub fn as_arr(&self) -> Option<&Vec<J>> {
        match self {
            J::Arr(a) => Some(a),
            _ => None,
        }
    }

    pub fn is_obj(&self) -> bool {
        matches!(self, J::Obj(_) | J::Ordered(_))
    }

    /// `m[key].(string)` with the zero value for anything else.
    pub fn str_at(&self, key: &str) -> String {
        self.get(key)
            .and_then(J::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// `m[key]`, nil when missing.
    pub fn at(&self, key: &str) -> J {
        self.get(key).cloned().unwrap_or(J::Null)
    }

    /// Converts `json.Number`s to float64, as std `Unmarshal` into `any` holds them.
    pub fn floats(self) -> J {
        match self {
            J::Num(s) => J::Float(s.parse().unwrap_or(0.0)),
            J::Int(n) => J::Float(n as f64),
            J::Arr(a) => J::Arr(a.into_iter().map(J::floats).collect()),
            J::Obj(kv) => J::Obj(kv.into_iter().map(|(k, v)| (k, v.floats())).collect()),
            J::Ordered(kv) => J::Ordered(kv.into_iter().map(|(k, v)| (k, v.floats())).collect()),
            v => v,
        }
    }
}

// ---------------------------------------------------------------------------
// Typed (struct) decoding: Go fills what it can and reports the first type
// mismatch. `Dec` collects that verdict.

/// Tracks whether a Go struct decode succeeded.
#[derive(Default)]
pub struct Dec {
    pub ok: bool,
}

impl Dec {
    pub fn new() -> Dec {
        Dec { ok: true }
    }

    /// A `string` field: null or missing is "", any other type a mismatch.
    pub fn string(&mut self, v: Option<&J>) -> String {
        match v {
            None | Some(J::Null) => String::new(),
            Some(J::Str(s)) => s.clone(),
            Some(_) => {
                self.ok = false;
                String::new()
            }
        }
    }

    /// A struct (or map) field: null or missing is the zero value.
    pub fn object<'a>(&mut self, v: Option<&'a J>) -> Option<&'a J> {
        match v {
            None | Some(J::Null) => None,
            Some(o @ (J::Obj(_) | J::Ordered(_))) => Some(o),
            Some(_) => {
                self.ok = false;
                None
            }
        }
    }

    /// A slice field.
    pub fn array<'a>(&mut self, v: Option<&'a J>) -> &'a [J] {
        match v {
            None | Some(J::Null) => &[],
            Some(J::Arr(a)) => a,
            Some(_) => {
                self.ok = false;
                &[]
            }
        }
    }

    /// A `*bool` field.
    pub fn opt_bool(&mut self, v: Option<&J>) -> Option<bool> {
        match v {
            None | Some(J::Null) => None,
            Some(J::Bool(b)) => Some(*b),
            Some(_) => {
                self.ok = false;
                None
            }
        }
    }

    /// A `map[string]any` field (numbers as float64).
    pub fn any_map(&mut self, v: Option<&J>) -> Option<J> {
        self.object(v).map(|o| o.clone().floats())
    }
}

// ---------------------------------------------------------------------------
// Parsing.

/// A JSON syntax error, worded as Go's `encoding/json` words it.
#[derive(Debug)]
pub struct SyntaxError(pub String);

impl std::fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    use_number: bool,
    /// Keep the literal text of every value (for raw fields).
    depth: usize,
}

/// Parses one JSON document (`json.Unmarshal` into `any`): numbers become
/// float64, or literals with `use_number`.
pub fn parse(input: &[u8], use_number: bool) -> Result<J, SyntaxError> {
    let mut p = Parser {
        b: input,
        i: 0,
        use_number,
        depth: 0,
    };
    p.ws();
    if p.i >= p.b.len() {
        return Err(SyntaxError("unexpected end of JSON input".into()));
    }
    let v = p.value()?;
    p.ws();
    if p.i < p.b.len() {
        return Err(p.invalid("after top-level value"));
    }
    Ok(v)
}

/// Parses `input` (a `json.RawMessage` holder): each member of a top-level
/// object with its raw text. Fails like [`parse`].
pub fn parse_raw_members(input: &[u8]) -> Result<Option<Vec<(String, String)>>, SyntaxError> {
    let mut p = Parser {
        b: input,
        i: 0,
        use_number: true,
        depth: 0,
    };
    p.ws();
    if p.i >= p.b.len() {
        return Err(SyntaxError("unexpected end of JSON input".into()));
    }
    if p.b[p.i] != b'{' {
        let v = p.value()?;
        p.ws();
        if p.i < p.b.len() {
            return Err(p.invalid("after top-level value"));
        }
        return match v {
            J::Null => Ok(Some(Vec::new())),
            _ => Ok(None),
        };
    }
    p.i += 1;
    let mut out = Vec::new();
    p.ws();
    if p.peek() == Some(b'}') {
        p.i += 1;
    } else {
        loop {
            p.ws();
            if p.peek() != Some(b'"') {
                return Err(p.invalid("looking for beginning of object key string"));
            }
            let k = p.string()?;
            p.ws();
            if p.peek() != Some(b':') {
                return Err(p.invalid("after object key"));
            }
            p.i += 1;
            p.ws();
            let start = p.i;
            p.value()?;
            let raw = String::from_utf8_lossy(&p.b[start..p.i]).into_owned();
            out.push((k, raw));
            p.ws();
            match p.peek() {
                Some(b',') => p.i += 1,
                Some(b'}') => {
                    p.i += 1;
                    break;
                }
                _ => return Err(p.invalid("after object key:value pair")),
            }
        }
    }
    p.ws();
    if p.i < p.b.len() {
        return Err(p.invalid("after top-level value"));
    }
    Ok(Some(out))
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        while let Some(c) = self.peek() {
            if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn invalid(&self, ctx: &str) -> SyntaxError {
        match self.b.get(self.i) {
            None => SyntaxError("unexpected end of JSON input".into()),
            Some(&c) => SyntaxError(format!("invalid character {} {ctx}", quote_char(c))),
        }
    }

    fn value(&mut self) -> Result<J, SyntaxError> {
        self.depth += 1;
        if self.depth > 10000 {
            return Err(SyntaxError("exceeded max depth".into()));
        }
        let v = match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(J::Str),
            Some(b't') => self.lit("true", J::Bool(true)),
            Some(b'f') => self.lit("false", J::Bool(false)),
            Some(b'n') => self.lit("null", J::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            _ => Err(self.invalid("looking for beginning of value")),
        };
        self.depth -= 1;
        v
    }

    fn lit(&mut self, word: &str, v: J) -> Result<J, SyntaxError> {
        for (n, &w) in word.as_bytes().iter().enumerate() {
            match self.peek() {
                Some(c) if c == w => self.i += 1,
                None => return Err(SyntaxError("unexpected end of JSON input".into())),
                Some(_) => {
                    let ctx = format!("in literal {word} (expecting {})", quote_char(w));
                    let _ = n;
                    return Err(self.invalid(&ctx));
                }
            }
        }
        Ok(v)
    }

    fn number(&mut self) -> Result<J, SyntaxError> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(c) if c.is_ascii_digit() => {
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
            }
            _ => return Err(self.invalid("in numeric literal")),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(self.invalid("after decimal point in numeric literal"));
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(self.invalid("in exponent of numeric literal"));
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        let lit = String::from_utf8_lossy(&self.b[start..self.i]).into_owned();
        if self.use_number {
            Ok(J::Num(lit))
        } else {
            Ok(J::Float(lit.parse().unwrap_or(0.0)))
        }
    }

    fn string(&mut self) -> Result<String, SyntaxError> {
        // Opening quote.
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(SyntaxError("unexpected end of JSON input".into()));
            };
            match c {
                b'"' => {
                    self.i += 1;
                    break;
                }
                b'\\' => {
                    self.i += 1;
                    let Some(e) = self.peek() else {
                        return Err(SyntaxError("unexpected end of JSON input".into()));
                    };
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi) {
                                // A surrogate pair, else U+FFFD as Go decodes it.
                                let save = self.i;
                                if self.b.get(self.i) == Some(&b'\\')
                                    && self.b.get(self.i + 1) == Some(&b'u')
                                {
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if (0xDC00..0xE000).contains(&lo) {
                                        char::from_u32(
                                            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00),
                                        )
                                        .unwrap_or('\u{FFFD}')
                                    } else {
                                        self.i = save;
                                        '\u{FFFD}'
                                    }
                                } else {
                                    '\u{FFFD}'
                                }
                            } else {
                                char::from_u32(hi).unwrap_or('\u{FFFD}')
                            }
                        }
                        _ => {
                            self.i -= 1;
                            return Err(self.invalid("in string escape code"));
                        }
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return Err(self.invalid("in string literal")),
                c => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
        // Go decodes invalid UTF-8 inside strings as U+FFFD.
        Ok(String::from_utf8(out).unwrap_or_else(|e| go_lossy_fffd(e.as_bytes())))
    }

    fn hex4(&mut self) -> Result<u32, SyntaxError> {
        let mut v = 0u32;
        for _ in 0..4 {
            let Some(c) = self.peek() else {
                return Err(SyntaxError("unexpected end of JSON input".into()));
            };
            let d = (c as char)
                .to_digit(16)
                .ok_or_else(|| self.invalid("in \\u hexadecimal character escape"))?;
            v = v * 16 + d;
            self.i += 1;
        }
        Ok(v)
    }

    fn object(&mut self) -> Result<J, SyntaxError> {
        self.i += 1;
        let mut kv = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(J::Obj(kv));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(self.invalid("looking for beginning of object key string"));
            }
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.invalid("after object key"));
            }
            self.i += 1;
            self.ws();
            let v = self.value()?;
            kv.push((k, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(J::Obj(kv));
                }
                _ => return Err(self.invalid("after object key:value pair")),
            }
        }
    }

    fn array(&mut self) -> Result<J, SyntaxError> {
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(J::Arr(out));
        }
        loop {
            self.ws();
            out.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(J::Arr(out));
                }
                _ => return Err(self.invalid("after array element")),
            }
        }
    }
}

fn quote_char(c: u8) -> String {
    match c {
        b'\'' => "'\\''".into(),
        b'"' => "'\"'".into(),
        c if (0x20..0x7f).contains(&c) => format!("'{}'", c as char),
        c => format!("'\\x{c:02x}'"),
    }
}

/// Replaces each invalid UTF-8 byte with U+FFFD (Go's decoding of a string).
fn go_lossy_fffd(b: &[u8]) -> String {
    go_string_with(b, '\u{FFFD}')
}

/// A Go string built from bytes: valid UTF-8 as is, each invalid byte kept
/// as [`INVALID_BYTE`] so `encoding/json` output matches Go's.
pub fn go_string(b: &[u8]) -> String {
    go_string_with(b, INVALID_BYTE)
}

fn go_string_with(mut b: &[u8], repl: char) -> String {
    let mut out = String::with_capacity(b.len());
    loop {
        match std::str::from_utf8(b) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let good = e.valid_up_to();
                out.push_str(std::str::from_utf8(&b[..good]).unwrap_or_default());
                out.push(repl);
                // Go's decoder moves on one byte at a time.
                b = &b[good + 1..];
            }
        }
    }
}

/// `s[:n]` on a Go string: a cut through a character leaves its bytes invalid.
pub fn go_truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    if s.is_char_boundary(n) {
        return s[..n].to_string();
    }
    let mut cut = n;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = s[..cut].to_string();
    for _ in cut..n {
        out.push(INVALID_BYTE);
    }
    out
}

/// The bytes Go would write for a string holding [`INVALID_BYTE`]s (files,
/// command lines): the replacement character's encoding stands in.
pub fn go_bytes(s: &str) -> Vec<u8> {
    s.replace(INVALID_BYTE, "\u{FFFD}").into_bytes()
}

// ---------------------------------------------------------------------------
// Marshaling.

/// `json.Marshal(v)`.
pub fn marshal(v: &J) -> String {
    let mut out = String::new();
    write_value(&mut out, v);
    out
}

fn write_value(out: &mut String, v: &J) {
    match v {
        J::Null => out.push_str("null"),
        J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        J::Int(n) => {
            let _ = write!(out, "{n}");
        }
        J::Float(f) => out.push_str(&format_float_json(*f)),
        J::Num(s) => out.push_str(if s.is_empty() { "0" } else { s }),
        J::Str(s) => write_string(out, s),
        J::Arr(a) => {
            out.push('[');
            for (i, e) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, e);
            }
            out.push(']');
        }
        J::Obj(kv) => {
            let sorted: BTreeMap<&str, &J> = kv.iter().map(|(k, v)| (k.as_str(), v)).collect();
            out.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(out, k);
                out.push(':');
                write_value(out, v);
            }
            out.push('}');
        }
        J::Ordered(kv) => {
            out.push('{');
            for (i, (k, v)) in kv.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(out, k);
                out.push(':');
                write_value(out, v);
            }
            out.push('}');
        }
        J::Raw(raw) => compact_into(out, raw),
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' => push_u00(out, c as u32),
            c if (c as u32) < 0x20 => push_u00(out, c as u32),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            INVALID_BYTE => out.push_str("\\ufffd"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_u00(out: &mut String, c: u32) {
    out.push_str("\\u00");
    out.push(HEX[(c >> 4) as usize & 0xf] as char);
    out.push(HEX[c as usize & 0xf] as char);
}

/// `json.Compact` with HTML escaping, as Marshal applies to a RawMessage.
fn compact_into(out: &mut String, raw: &str) {
    let mut in_str = false;
    let mut esc = false;
    for c in raw.chars() {
        if in_str {
            if esc {
                esc = false;
                out.push(c);
                continue;
            }
            match c {
                '\\' => {
                    esc = true;
                    out.push(c);
                }
                '"' => {
                    in_str = false;
                    out.push(c);
                }
                '<' | '>' | '&' => push_u00(out, c as u32),
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                c => out.push(c),
            }
        } else {
            match c {
                ' ' | '\t' | '\n' | '\r' => {}
                '"' => {
                    in_str = true;
                    out.push(c);
                }
                c => out.push(c),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Go float formatting.

/// The shortest round-trip decimal digits of `f` (non-zero, finite) and the
/// decimal point position: `f = 0.d1d2… × 10^dp`.
fn shortest_digits(f: f64) -> (String, i32) {
    let e = format!("{:e}", f.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let digits = digits.trim_end_matches('0').to_string();
    let digits = if digits.is_empty() {
        "0".to_string()
    } else {
        digits
    };
    (digits, exp + 1)
}

fn fmt_f(digits: &str, dp: i32, prec: i32) -> String {
    let d = digits.as_bytes();
    let nd = d.len() as i32;
    let mut out = String::new();
    if dp > 0 {
        for i in 0..dp {
            out.push(if i < nd { d[i as usize] as char } else { '0' });
        }
    } else {
        out.push('0');
    }
    if prec > 0 {
        out.push('.');
        for i in 1..=prec {
            let j = dp + i - 1;
            out.push(if j >= 0 && j < nd {
                d[j as usize] as char
            } else {
                '0'
            });
        }
    }
    out
}

fn fmt_e(digits: &str, dp: i32) -> String {
    let mut out = String::new();
    out.push_str(&digits[..1]);
    if digits.len() > 1 {
        out.push('.');
        out.push_str(&digits[1..]);
    }
    let exp = dp - 1;
    out.push('e');
    out.push(if exp < 0 { '-' } else { '+' });
    let a = exp.abs();
    if a < 10 {
        out.push('0');
    }
    let _ = write!(out, "{a}");
    out
}

/// A float64 as `encoding/json` writes it.
pub fn format_float_json(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let neg = if f < 0.0 { "-" } else { "" };
    let abs = f.abs();
    let (digits, dp) = shortest_digits(f);
    if abs < 1e-6 || abs >= 1e21 {
        let mut s = fmt_e(&digits, dp);
        // Go cleans up e-09 to e-9.
        if let Some(i) = s.find("e-0") {
            s.replace_range(i..i + 3, "e-");
        }
        return format!("{neg}{s}");
    }
    let nd = digits.len() as i32;
    format!("{neg}{}", fmt_f(&digits, dp, (nd - dp).max(0)))
}

/// A float64 as `%v` writes it (strconv 'g', shortest).
pub fn format_float_v(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    let neg = if f < 0.0 { "-" } else { "" };
    let (digits, dp) = shortest_digits(f);
    let exp = dp - 1;
    // %v is shortest 'g', which switches to %e at exponent 6.
    if !(-4..6).contains(&exp) {
        return format!("{neg}{}", fmt_e(&digits, dp));
    }
    let nd = digits.len() as i32;
    format!("{neg}{}", fmt_f(&digits, dp, (nd - dp).max(0)))
}

/// `fmt.Sprintf("%v", v)` for a value decoded into `any`.
pub fn fmt_v(v: &J) -> String {
    match v {
        J::Null => "<nil>".into(),
        J::Bool(b) => b.to_string(),
        J::Int(n) => n.to_string(),
        J::Float(f) => format_float_v(*f),
        J::Num(s) => s.clone(),
        J::Str(s) => s.clone(),
        J::Raw(s) => format!("{:?}", s.as_bytes()).replace(',', ""),
        J::Arr(a) => format!("[{}]", a.iter().map(fmt_v).collect::<Vec<_>>().join(" ")),
        J::Obj(kv) | J::Ordered(kv) => {
            let sorted: BTreeMap<&str, &J> = kv.iter().map(|(k, v)| (k.as_str(), v)).collect();
            let parts: Vec<String> = sorted
                .iter()
                .map(|(k, v)| format!("{k}:{}", fmt_v(v)))
                .collect();
            format!("map[{}]", parts.join(" "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_format_like_go() {
        assert_eq!(format_float_json(0.0125 * 3.0), "0.037500000000000006");
        assert_eq!(format_float_json(1e21), "1e+21");
        assert_eq!(format_float_json(1.5e-7), "1.5e-7");
        assert_eq!(format_float_json(100.0), "100");
        assert_eq!(format_float_json(0.72), "0.72");
        assert_eq!(format_float_v(1e6), "1e+06");
        assert_eq!(format_float_v(123456789.0), "1.23456789e+08");
        assert_eq!(format_float_v(0.0001), "0.0001");
        assert_eq!(format_float_v(0.00001), "1e-05");
        assert_eq!(format_float_v(3.0), "3");
    }

    #[test]
    fn marshal_sorts_and_escapes() {
        let v = obj([
            ("b", J::from("<a&b>")),
            ("a", J::Int(1)),
            ("c", J::Str(format!("x{INVALID_BYTE}\u{2028}"))),
        ]);
        assert_eq!(
            marshal(&v),
            "{\"a\":1,\"b\":\"\\u003ca\\u0026b\\u003e\",\"c\":\"x\\ufffd\\u2028\"}"
        );
    }

    #[test]
    fn parse_round_trips_number_literals() {
        let v = parse(br#"{"state": "pending", "b": 1.0}"#, true).unwrap();
        assert_eq!(marshal(&v), r#"{"b":1.0,"state":"pending"}"#);
        let v = parse(br#"{"b": 1.0}"#, false).unwrap();
        assert_eq!(marshal(&v), r#"{"b":1}"#);
    }

    #[test]
    fn truncation_marks_cut_bytes() {
        let s = go_truncate("ab—", 3);
        assert_eq!(marshal(&J::Str(s)), "\"ab\\ufffd\"");
    }
}
