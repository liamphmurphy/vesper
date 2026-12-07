//! One raw log line: a JSON object, logfmt pairs, or text with a leading timestamp and a level
//! word among its first tokens.

use std::sync::LazyLock;

use super::{RbLogLevel, RbLogLine};
use crate::rich_blocks::engineering::json::{self, Json};
use crate::rich_blocks::engineering::text;

pub(super) fn parse_line(text: &str) -> RbLogLine {
    if text.starts_with('{')
        && let Some(line) = json_line(text)
    {
        return line;
    }
    if regex!(r"(?:^|\s)(?:level|lvl|msg)=").is_match(text) {
        return logfmt_line(text);
    }
    text_line(text)
}

const MESSAGE_KEYS: [&str; 4] = ["msg", "message", "@m", "event"];
const TIME_KEYS: [&str; 6] = ["time", "ts", "timestamp", "@timestamp", "@t", "t"];
const LEVEL_KEYS: [&str; 5] = ["level", "lvl", "severity", "@l", "loglevel"];
const SOURCE_KEYS: [&str; 6] = ["source", "logger", "component", "caller", "name", "module"];

fn json_line(text: &str) -> Option<RbLogLine> {
    let Json::Object(obj) = json::parse(text)? else {
        return None;
    };
    let level = LEVEL_KEYS.iter().find_map(|k| {
        let value = obj.get(*k)?;
        match value.as_str() {
            Some(s) => RbLogLevel::from_word(s),
            None => value.double_val().map(RbLogLevel::from_number),
        }
    });
    let time = TIME_KEYS.iter().find_map(|k| {
        let value = obj.get(*k)?;
        value
            .trimmed_string()
            .or_else(|| value.double_val().map(format_number))
    });
    let source = SOURCE_KEYS
        .iter()
        .find_map(|k| obj.get(*k).and_then(Json::trimmed_string));
    let mut message = MESSAGE_KEYS
        .iter()
        .find_map(|k| obj.get(*k).and_then(Json::trimmed_string))
        .unwrap_or_default();
    // Fields beyond the usual ones carry the detail (err, id, path): keep them on the line.
    let known = |k: &str| {
        [&MESSAGE_KEYS[..], &TIME_KEYS, &LEVEL_KEYS, &SOURCE_KEYS]
            .iter()
            .any(|keys| keys.contains(&k))
    };
    let extras: Vec<String> = obj
        .iter()
        .filter(|(k, _)| !known(k))
        .map(|(k, v)| format!("{k}={}", compact(v)))
        .collect();
    if !extras.is_empty() {
        if !message.is_empty() {
            message.push(' ');
        }
        message.push_str(&extras.join(" "));
    }
    Some(RbLogLine {
        time,
        level,
        source,
        message: if message.is_empty() {
            text.to_string()
        } else {
            message
        },
    })
}

fn compact(value: &Json) -> String {
    match value {
        Json::Str(s) if s.contains(' ') => format!("\"{s}\""),
        Json::Str(s) => s.clone(),
        Json::Int(n) => n.to_string(),
        Json::Double(d) => json::swift_double_description(*d),
        Json::Bool(b) => b.to_string(),
        Json::Null => "null".into(),
        other => json::encode(other),
    }
}

/// A number as `.number.grouping(.never)` in en_US writes it: at most six fraction digits
/// (rounded half to even), trailing zeros dropped.
fn format_number(d: f64) -> String {
    let digits = format!("{}", d.abs());
    let (int_part, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let mut int_digits: Vec<u8> = int_part.bytes().collect();
    let mut frac_digits: Vec<u8> = frac.bytes().collect();
    if frac_digits.len() > 6 {
        let rest = frac_digits.split_off(6);
        let round_up = match rest[0] {
            b'6'..=b'9' => true,
            b'5' if rest[1..].iter().any(|&b| b != b'0') => true,
            b'5' => {
                let last = frac_digits.last().copied().unwrap_or(b'0');
                (last - b'0') % 2 == 1
            }
            _ => false,
        };
        if round_up {
            let mut carry = true;
            for digit in frac_digits
                .iter_mut()
                .rev()
                .chain(int_digits.iter_mut().rev())
            {
                if *digit == b'9' {
                    *digit = b'0';
                } else {
                    *digit += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                int_digits.insert(0, b'1');
            }
        }
    }
    while frac_digits.last() == Some(&b'0') {
        frac_digits.pop();
    }
    let mut out = String::new();
    if d < 0.0 {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&int_digits).unwrap_or("0"));
    if !frac_digits.is_empty() {
        out.push('.');
        out.push_str(std::str::from_utf8(&frac_digits).unwrap_or(""));
    }
    out
}

/// `time=… level=warn msg="slow turn" turn=41`.
fn logfmt_line(text: &str) -> RbLogLine {
    let chars: Vec<char> = text.chars().collect();
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut loose: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let token_start = i;
        while i < chars.len() && chars[i] != ' ' && chars[i] != '=' {
            i += 1;
        }
        if i >= chars.len() || chars[i] != '=' {
            loose.push(chars[token_start..i].iter().collect());
            continue;
        }
        let key: String = chars[token_start..i].iter().collect();
        i += 1;
        let mut value = String::new();
        if i < chars.len() && chars[i] == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                }
                value.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
        } else {
            while i < chars.len() && chars[i] != ' ' {
                value.push(chars[i]);
                i += 1;
            }
        }
        pairs.push((key, value));
    }
    let mut take = |keys: &[&str]| {
        let index = pairs.iter().position(|(k, _)| keys.contains(&k.as_str()))?;
        let value = pairs.remove(index).1;
        (!value.is_empty()).then_some(value)
    };
    let level = take(&["level", "lvl", "severity"]).and_then(|s| RbLogLevel::from_word(&s));
    let time = take(&["time", "ts", "timestamp", "t"]);
    let source = take(&["source", "logger", "component", "caller", "module"]);
    let msg = take(&["msg", "message"]);
    let rest = pairs.iter().map(|(k, v)| {
        if v.contains(' ') {
            format!("{k}=\"{v}\"")
        } else {
            format!("{k}={v}")
        }
    });
    let message = msg
        .into_iter()
        .chain(loose)
        .chain(rest)
        .collect::<Vec<_>>()
        .join(" ");
    RbLogLine {
        time,
        level,
        source,
        message: if message.is_empty() {
            text.to_string()
        } else {
            message
        },
    }
}

/// A leading timestamp, bracketed or not, followed by whitespace or the end. fancy-regex for the
/// lookahead, which decides between the time formats' optional parts as Swift's does.
static TIMESTAMP: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(
        r"^\[?(\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(?::\d{2}(?:[.,]\d+)?)?(?:Z|[+-]\d{2}:?\d{2})?|\d{4}/\d{2}/\d{2} \d{2}:\d{2}:\d{2}(?:\.\d+)?|\d{2}:\d{2}:\d{2}(?:[.,]\d+)?)\]?(?=\s|$)",
    )
    .expect("valid regex")
});

/// `2026-12-01T12:00:01Z [ERROR] [api] message`, `12:00:01.120 WARN runner: slow`, `ERROR: x`.
fn text_line(text: &str) -> RbLogLine {
    let mut rest: String = text.to_string();
    let mut time = None;
    if let Ok(Some(m)) = TIMESTAMP.captures(&rest)
        && let (Some(whole), Some(t)) = (m.get(0), m.get(1))
    {
        time = Some(t.as_str().to_string());
        rest = rest[whole.end()..]
            .trim_start_matches(char::is_whitespace)
            .to_string();
    }
    let mut level = None;
    // The level is a whole word among the first few tokens, bracketed or not. It's cut from the
    // message only when it reads as a label (first, bracketed or in capitals), so "connection
    // error occurred" keeps its words. Tokens split on any whitespace (zap separates with tabs),
    // and a token's label ends at its first colon, so Python's default `WARNING:root:message`
    // reads too.
    for (position, (start, token)) in tokens(&rest).into_iter().take(4).enumerate() {
        let label = token.split(':').next().unwrap_or("");
        let word = label.trim_matches(['[', ']', '(', ')', '<', '>', '|', ',']);
        let Some(found) = RbLogLevel::from_word(word) else {
            continue;
        };
        level = Some(found);
        if position == 0 || token.starts_with('[') || word == word.to_uppercase() {
            let after = rest[start + label.len()..]
                .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
            rest = format!("{}{after}", &rest[..start]);
        }
        break;
    }
    let mut source = None;
    if let Some(m) = regex!(r"^\[([^\]\s]+)\]\s*").captures(&rest) {
        source = Some(m[1].to_string());
        rest = rest[m.get(0).map_or(0, |w| w.end())..].to_string();
    }
    let message = text::trimmed(&rest);
    RbLogLine {
        time,
        level,
        source,
        message: if message.is_empty() {
            text.to_string()
        } else {
            message
        },
    }
}

/// The whitespace-separated tokens with their byte offsets.
fn tokens(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(st)) => {
                out.push((st, &s[st..i]));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(st) = start {
        out.push((st, &s[st..]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_format_like_en_us() {
        assert_eq!(format_number(1733054400.0), "1733054400");
        assert_eq!(format_number(1.5), "1.5");
        assert_eq!(format_number(0.1234565), "0.123456");
        assert_eq!(format_number(0.1234575), "0.123458");
        assert_eq!(format_number(9.9999999), "10");
        assert_eq!(format_number(-2.25), "-2.25");
    }

    #[test]
    fn tokens_keep_their_offsets() {
        assert_eq!(tokens(" a\tbb  c"), vec![(1, "a"), (3, "bb"), (7, "c")]);
    }
}
