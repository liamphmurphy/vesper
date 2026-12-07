//! Shared types and pure helpers for `shell::bridge`.

use std::fmt;

/// Errors returned by `shell::bridge` FFI entry points.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ShBrError {
    Malformed { message: String },
    Validation { message: String },
}

impl fmt::Display for ShBrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShBrError::Malformed { message } | ShBrError::Validation { message } => {
                write!(f, "{message}")
            }
        }
    }
}

impl std::error::Error for ShBrError {}

/// An API call produced by capture/drop/inbox policy builders.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrApiCall {
    pub method: String,
    pub path: String,
    pub body_json: String,
}

/// Checks whether `s` matches a standard 8-4-4-4-12 hex UUID (case-insensitive).
pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Reserved slugs in `AppsHomeLogic` (includes `"sheets"`).
pub(crate) const APPS_HOME_RESERVED_SLUGS: &[&str] =
    &["new", "api", "slides", "designs", "docs", "sheets"];

/// Reserved slugs in `CustomAppBridgeLogic`.
pub(crate) const BRIDGE_RESERVED_SLUGS: &[&str] = &["new", "api", "slides", "designs", "docs"];

pub(crate) fn validate_slug_with_reserved(slug: &str, reserved: &[&str]) -> Option<String> {
    let s = slug.trim();
    let bytes = s.as_bytes();
    let valid_shape = !bytes.is_empty()
        && bytes.len() <= 48
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    if !valid_shape {
        return Some(
            "Use 1\u{2013}48 lowercase letters, digits, or hyphens starting with a letter or digit."
                .to_string(),
        );
    }
    if reserved.contains(&s) {
        return Some(format!("\"{s}\" is a reserved Vesper route."));
    }
    None
}

/// Decodes `%XX` UTF-8 sequences. Returns `None` on malformed `%` escapes or invalid UTF-8.
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Encodes arbitrary bytes as standard base64 with `=` padding.
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

/// Parsed components of a hierarchical URL (`scheme://[userinfo@]host[:port][path][?query][#frag]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub scheme: String,
    pub has_userinfo: bool,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
}

/// Parses a URL with an explicit `scheme://authority...` structure.
/// Rejects whitespace/control characters, invalid ports, or empty schemes.
pub(crate) fn parse_url(raw: &str) -> Option<ParsedUrl> {
    if raw.is_empty()
        || raw
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'<' || b == b'>')
    {
        return None;
    }
    let sep = raw.find("://")?;
    let scheme_raw = &raw[..sep];
    if scheme_raw.is_empty()
        || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
        || !scheme_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    let after = &raw[sep + 3..];

    // Strip fragment first.
    let without_frag = match after.find('#') {
        Some(idx) => &after[..idx],
        None => after,
    };
    // Split query.
    let (auth_and_path, query) = match without_frag.find('?') {
        Some(idx) => (
            &without_frag[..idx],
            Some(without_frag[idx + 1..].to_string()),
        ),
        None => (without_frag, None),
    };
    // Split authority and path.
    let (authority, path) = match auth_and_path.find('/') {
        Some(idx) => (&auth_and_path[..idx], auth_and_path[idx..].to_string()),
        None => (auth_and_path, String::new()),
    };

    let (has_userinfo, host_port) = match authority.rfind('@') {
        Some(idx) => (true, &authority[idx + 1..]),
        None => (false, authority),
    };

    let (host, port) = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        let h = &host_port[..=end];
        let rest = &host_port[end + 1..];
        let p = if rest.is_empty() {
            None
        } else {
            let port_str = rest.strip_prefix(':')?;
            if port_str.is_empty() {
                None
            } else {
                Some(port_str.parse::<u16>().ok()?)
            }
        };
        (h.to_string(), p)
    } else if let Some(colon) = host_port.rfind(':') {
        let h = &host_port[..colon];
        let port_str = &host_port[colon + 1..];
        let p = if port_str.is_empty() {
            None
        } else {
            Some(port_str.parse::<u16>().ok()?)
        };
        (h.to_string(), p)
    } else {
        (host_port.to_string(), None)
    };

    if host.is_empty() {
        return None;
    }

    Some(ParsedUrl {
        scheme,
        has_userinfo,
        host,
        port,
        path,
        query,
    })
}

/// Converts a UTC Unix timestamp (seconds) to `(year, month, day, hour, minute, second)`.
/// Uses Howard Hinnant's civil-from-days algorithm.
pub(crate) fn unix_secs_to_civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = (rem / 3_600) as u32;
    let minute = ((rem % 3_600) / 60) as u32;
    let second = (rem % 60) as u32;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, hour, minute, second)
}

/// Converts a validated UTC civil date/time to Unix timestamp seconds.
/// Returns `None` if month/day/time is out of range (including leap-year day validation).
pub(crate) fn civil_to_unix_secs(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<i64> {
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 {
        (month - 3) as u64
    } else {
        (month + 9) as u64
    };
    let doy = (153 * mp + 2) / 5 + (day - 1) as u64;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400 + (hour as i64) * 3_600 + (minute as i64) * 60 + (second as i64))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parses an ISO-8601 / RFC-3339 timestamp (with optional fractional seconds and `Z` or `±HH:MM` offset)
/// into UTC milliseconds since the Unix epoch.
pub(crate) fn parse_iso8601_utc_millis(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    let base_secs = civil_to_unix_secs(year, month, day, hour, minute, second)?;

    let mut pos = 19;
    let mut millis: i64 = 0;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == start {
            return None;
        }
        let frac = &s[start..pos];
        let mut mul = 100;
        for ch in frac.bytes().take(3) {
            millis += ((ch - b'0') as i64) * mul;
            mul /= 10;
        }
    }

    let tz = &s[pos..];
    let offset_secs: i64 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() == 6
        && (tz.starts_with('+') || tz.starts_with('-'))
        && tz.as_bytes()[3] == b':'
    {
        let sign: i64 = if tz.starts_with('+') { 1 } else { -1 };
        let th: i64 = tz[1..3].parse().ok()?;
        let tm: i64 = tz[4..6].parse().ok()?;
        if th > 23 || tm > 59 {
            return None;
        }
        sign * (th * 3_600 + tm * 60)
    } else {
        return None;
    };

    Some((base_secs - offset_secs) * 1_000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip() {
        // 2026-12-05T10:11:12Z == 1_796_465_472
        assert_eq!(unix_secs_to_civil(1_796_465_472), (2026, 12, 5, 10, 11, 12));
        assert_eq!(
            civil_to_unix_secs(2026, 12, 5, 10, 11, 12),
            Some(1_796_465_472)
        );
        assert_eq!(civil_to_unix_secs(2026, 2, 29, 0, 0, 0), None);
        assert_eq!(
            civil_to_unix_secs(2024, 2, 29, 0, 0, 0),
            Some(1_709_164_800)
        );
    }

    #[test]
    fn iso8601_parses_plain_fractional_and_offsets() {
        assert_eq!(
            parse_iso8601_utc_millis("2026-12-05T10:11:12Z"),
            Some(1_796_465_472_000)
        );
        assert_eq!(
            parse_iso8601_utc_millis("2026-12-05T10:11:12.25Z"),
            Some(1_796_465_472_250)
        );
        assert_eq!(
            parse_iso8601_utc_millis("2026-12-05T12:11:12+02:00"),
            Some(1_796_465_472_000)
        );
        assert_eq!(parse_iso8601_utc_millis("not-a-date"), None);
    }

    #[test]
    fn base64_matches_standard() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"a,b\n1,2\n"), "YSxiCjEsMgo=");
    }
}
