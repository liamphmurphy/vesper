//! Step 3 Chat Stream, Pacer, Transcript Segmentation, and Aside Logic.
//!
//! All exported UniFFI types and functions use the `Cs*` / `cs_*` prefix so there are zero name
//! collisions with `VesperCore`'s Swift types or other Rust modules.

pub mod aside;
pub mod pacer;
pub mod stream_store;
pub mod transcript;

/// Matches Foundation's `CharacterSet.whitespaces` (Unicode `Zs` + `\t`, excluding line breaks).
pub(super) fn is_horizontal_whitespace(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
}

/// Trims Foundation's `.whitespaces` from both ends.
pub(super) fn trim_whitespaces(s: &str) -> &str {
    s.trim_matches(is_horizontal_whitespace)
}

/// Trims Foundation's `.whitespacesAndNewlines` (Unicode `White_Space`) from both ends.
pub(super) fn trim_ws_nl(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// Validates a canonical hyphenated 36-character UUID (case-insensitive hex).
pub(super) fn is_uuid(raw: &str) -> bool {
    let s = trim_ws_nl(raw);
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff…](Z|±HH:MM)`) into seconds since
/// 1970-01-01T00:00:00Z, truncating fractional seconds to milliseconds to match `APIDate.parse`.
pub(super) fn parse_rfc3339_epoch(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let digits = |at: usize, count: usize| -> Option<i64> {
        if at + count > b.len() {
            return None;
        }
        let mut value: i64 = 0;
        for &byte in &b[at..at + count] {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + (byte - b'0') as i64;
        }
        Some(value)
    };

    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let year = digits(0, 4)?;
    let month = digits(5, 2)?;
    let day = digits(8, 2)?;
    let hour = digits(11, 2)?;
    let minute = digits(14, 2)?;
    let second = digits(17, 2)?;

    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(month, year)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut i = 19;
    let mut millis: i64 = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            if i - start < 3 {
                millis = millis * 10 + (b[i] - b'0') as i64;
            }
            i += 1;
        }
        let count = i - start;
        if count == 0 {
            return None;
        }
        for _ in count..3 {
            millis *= 10;
        }
    }

    if i >= b.len() {
        return None;
    }

    let offset: i64 = match b[i] {
        b'Z' | b'z' => {
            i += 1;
            0
        }
        b'+' | b'-' => {
            if b.len() != i + 6 || b[i + 3] != b':' {
                return None;
            }
            let oh = digits(i + 1, 2)?;
            let om = digits(i + 4, 2)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let sign = if b[i] == b'-' { -1 } else { 1 };
            i += 6;
            sign * (oh * 3600 + om * 60)
        }
        _ => return None,
    };

    if i != b.len() {
        return None;
    }

    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds as f64 + (millis as f64) / 1000.0)
}

fn days_in_month(month: i64, year: i64) -> i64 {
    match month {
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_timestamps() {
        assert_eq!(parse_rfc3339_epoch("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_rfc3339_epoch("1970-01-01T01:00:00+01:00"), Some(0.0));
        assert_eq!(parse_rfc3339_epoch("1970-01-01T00:00:01.25Z"), Some(1.25));
        assert_eq!(
            parse_rfc3339_epoch("1970-01-01T00:00:01.123456789Z"),
            Some(1.123)
        );
        assert_eq!(parse_rfc3339_epoch("not-a-date"), None);
        assert_eq!(parse_rfc3339_epoch(""), None);
    }
}
