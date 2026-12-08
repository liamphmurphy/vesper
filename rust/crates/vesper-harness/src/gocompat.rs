//! Byte-for-byte reproductions of the Go standard-library formatting the
//! harness output depends on. Instructions files, SKILL.md frontmatter, TOML
//! config values and validation messages are read by the same CLIs and the
//! same database the Go server feeds, so "close enough" formatting would show
//! up as churn in every generated file.

use serde::{Deserialize, Deserializer, Serializer};

/// Go's `strconv.Quote` (and `fmt`'s `%q` on strings): a double-quoted Go
/// string literal with non-printable runes escaped.
pub fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if go_is_print(c) => out.push(c),
            '\u{07}' => out.push_str("\\a"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push('"');
    out
}

/// Go's `unicode.IsPrint`: letters, marks, numbers, punctuation, symbols and
/// the ASCII space. Rust has no general-category tables in std, so this
/// excludes the categories Go rejects explicitly (controls, non-ASCII spaces,
/// line/paragraph separators, format characters, private use and the
/// noncharacters U+FFFE/U+FFFF). Unassigned code points (Go: not printable)
/// pass through raw; they don't occur in the names and messages quoted here.
pub fn go_is_print(c: char) -> bool {
    let u = c as u32;
    if (0x20..=0x7e).contains(&u) {
        return true;
    }
    if c.is_control() {
        return false;
    }
    !matches!(u,
        // Zs other than U+0020, Zl, Zp.
        0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000
        // Cf.
        | 0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890 | 0x891 | 0x8e2 | 0x180e
        | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff
        | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3
        | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f
        // Co.
        | 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd
        // Noncharacters.
        | 0xfffe | 0xffff)
}

/// Go's `json.Marshal` of a string: HTML-safe escaping (`<`, `>`, `&` as
/// six-character unicode escapes), `\b`/`\f` short escapes, and U+2028/U+2029
/// escaped, exactly as encoding/json writes them.
pub fn go_json_string(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '<' | '>' | '&' => out.push_str(&format!("\\u00{:02x}", c as u32)),
            c if (c as u32) < 0x20 => {
                let b = c as usize;
                out.push_str("\\u00");
                out.push(HEX[b >> 4] as char);
                out.push(HEX[b & 0xf] as char);
            }
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `strings.Join(strings.Fields(s), " ")`: collapses every run of Unicode
/// white space to one space and trims the ends. Rust's `split_whitespace`
/// uses the same White_Space set as Go's `unicode.IsSpace`.
pub fn collapse_fields(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Go's `time.ParseDuration`, in nanoseconds: `[-+]?(\d*(\.\d*)?unit)+` or a
/// bare `0`. Returns `None` where Go returns an error.
pub fn go_parse_duration(s: &str) -> Option<i128> {
    let (neg, mut rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if rest == "0" {
        return Some(0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: f64 = 0.0;
    while !rest.is_empty() {
        let num_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        let num = &rest[..num_len];
        if num.is_empty() || num == "." || num.matches('.').count() > 1 {
            return None;
        }
        rest = &rest[num_len..];
        let unit_len = rest
            .bytes()
            .take_while(|b| !b.is_ascii_digit() && *b != b'.')
            .count();
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];
        let scale: f64 = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        let value: f64 = num.parse().ok()?;
        total += value * scale;
    }
    if total > i64::MAX as f64 {
        return None;
    }
    let nanos = total as i128;
    Some(if neg { -nanos } else { nanos })
}

/// Serializes an `f64` the way Go's encoding/json does for the values usage
/// and pricing carry: integral values without a fraction (`0`, not `0.0`).
/// Other values use serde_json's shortest form, which matches Go everywhere
/// except magnitudes in [1e-6, 1e-5) and [1e16, 1e21), where both parse to
/// the same number (and jsonb normalizes them anyway).
pub fn go_f64<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        s.serialize_i64(*v as i64)
    } else {
        s.serialize_f64(*v)
    }
}

/// Deserializes Go's `null` (a nil slice or map) as the type's default, so
/// specs and events written by Go decode however they were encoded.
pub fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// `omitempty` for numbers and bools.
pub fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// `omitempty` for floats.
pub fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// `omitempty` for bools.
pub fn is_false(v: &bool) -> bool {
    !*v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_matches_go() {
        let inputs = [
            "plain",
            "quote\"back\\slash",
            "tab\tnl\ncr\r",
            "nbsp\u{a0}",
            "zwsp\u{200b}",
            "emoji\u{1F600}",
            "bell\u{07}\u{08}\u{0c}\u{0b}",
            "del\u{7f}\u{01}",
            "soft\u{ad}hy",
            "bom\u{feff}",
            "ls\u{2028}",
            "cjk\u{6f22}\u{5b57}",
            "private\u{e000}",
            "combining e\u{301}",
            "ideo\u{3000}sp",
            "\u{E0001}tag",
            "",
            "'single'",
        ];
        let got: String = inputs.iter().map(|s| go_quote(s) + "\n").collect();
        assert_eq!(got, include_str!("../testdata/golden/go_quote.txt"));
    }

    #[test]
    fn json_string_matches_go() {
        assert_eq!(
            go_json_string("Use <when> & \"q\" \u{2028} \t\u{08}\u{0c}\u{01} é \\"),
            "\"Use \\u003cwhen\\u003e \\u0026 \\\"q\\\" \\u2028 \\t\\b\\f\\u0001 é \\\\\""
        );
    }

    #[test]
    fn durations() {
        assert_eq!(go_parse_duration("2h"), Some(7_200_000_000_000));
        assert_eq!(go_parse_duration("1h30m"), Some(5_400_000_000_000));
        assert_eq!(go_parse_duration("1.5s"), Some(1_500_000_000));
        assert_eq!(go_parse_duration("0"), Some(0));
        assert_eq!(go_parse_duration("-45m"), Some(-2_700_000_000_000));
        for bad in ["", "two hours", "2", "h", ".s", "1x"] {
            assert_eq!(go_parse_duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn fields() {
        assert_eq!(collapse_fields("  a \n b\u{a0}\tc  "), "a b c");
    }
}
