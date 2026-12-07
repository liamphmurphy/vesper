//! Internal helpers for RFC3339 date parsing, UTC calendar math, UUID checks, base64url,
//! and string clipping shared across `domains::chat_companion::companion`.

/// Live run states mirrored from `RunLogic.liveStates`.
pub(crate) const LIVE_RUN_STATES: &[&str] = &[
    "queued",
    "starting",
    "running",
    "waiting",
    "waiting_for_quota",
    "paused",
];

/// Terminal run states mirrored from `RunLogic.terminalStates`.
pub(crate) const TERMINAL_RUN_STATES: &[&str] = &["completed", "failed", "blocked", "cancelled"];

pub(crate) fn is_live_run_state(state: &str) -> bool {
    LIVE_RUN_STATES.contains(&state)
}

pub(crate) fn is_terminal_run_state(state: &str) -> bool {
    TERMINAL_RUN_STATES.contains(&state)
}

/// Validates a canonical 8-4-4-4-12 hexadecimal UUID string.
pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Trims whitespace and clips to at most `max_chars` Unicode scalar values, appending `…` if clipped.
pub(crate) fn clip_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Parses an RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff...](Z|±HH:MM)`) into Unix epoch seconds.
pub(crate) fn parse_rfc3339_epoch_secs(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-'
        || b[7] != b'-'
        || !(b[10] == b'T' || b[10] == b't' || b[10] == b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_digits(b, 0, 4)? as i64;
    let month = parse_digits(b, 5, 2)?;
    let day = parse_digits(b, 8, 2)?;
    let hour = parse_digits(b, 11, 2)? as i64;
    let minute = parse_digits(b, 14, 2)? as i64;
    let second = parse_digits(b, 17, 2)? as i64;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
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
        let mut frac_digits = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            if frac_digits < 3 {
                millis = millis * 10 + (b[i] - b'0') as i64;
                frac_digits += 1;
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        while frac_digits < 3 {
            millis *= 10;
            frac_digits += 1;
        }
    }

    if i >= b.len() {
        return None;
    }
    let tz_offset_secs: i64 = match b[i] {
        b'Z' | b'z' => {
            if i + 1 != b.len() {
                return None;
            }
            0
        }
        b'+' | b'-' => {
            let sign: i64 = if b[i] == b'+' { 1 } else { -1 };
            if i + 6 != b.len() || b[i + 3] != b':' {
                return None;
            }
            let tz_h = parse_digits(b, i + 1, 2)? as i64;
            let tz_m = parse_digits(b, i + 4, 2)? as i64;
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            sign * (tz_h * 3600 + tz_m * 60)
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let whole_secs = days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs;
    Some(whole_secs as f64 + (millis as f64) / 1000.0)
}

/// Returns Unix epoch seconds for an RFC3339 string, or `0.0` if missing/unparseable (matches `APIDate.epoch`).
pub(crate) fn rfc3339_epoch_or_zero(s: Option<&str>) -> f64 {
    s.and_then(parse_rfc3339_epoch_secs).unwrap_or(0.0)
}

fn parse_digits(b: &[u8], at: usize, count: usize) -> Option<u32> {
    if at + count > b.len() {
        return None;
    }
    let mut val = 0u32;
    for &ch in &b[at..at + count] {
        if !ch.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (ch - b'0') as u32;
    }
    Some(val)
}

pub(crate) fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub(crate) fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days algorithm: days since 1970-01-01.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Howard Hinnant's civil-from-days inverse: returns `(year, month, day)` in UTC.
pub(crate) fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Adds `delta_months` to `(year, month)` and returns `(new_year, new_month)`.
pub(crate) fn add_months(year: i64, month: u32, delta_months: i64) -> (i64, u32) {
    let total = year * 12 + (month as i64 - 1) + delta_months;
    let new_year = total.div_euclid(12);
    let new_month = (total.rem_euclid(12) + 1) as u32;
    (new_year, new_month)
}

/// Formats a UTC `(year, month, day)` midnight as `YYYY-MM-DDT00:00:00Z`.
pub(crate) fn format_utc_midnight_iso(year: i64, month: u32, day: u32) -> String {
    format!("{year:04}-{month:02}-{day:02}T00:00:00Z")
}

/// Base64URL encode without padding.
pub(crate) fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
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
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
    }
    out
}

/// Base64URL decode (accepts unpadded or `=`-padded base64url or standard base64).
pub(crate) fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let stripped = input.trim_end_matches('=');
    let mut buf = Vec::with_capacity(stripped.len() * 3 / 4);
    let mut accum: u32 = 0;
    let mut bits: u32 = 0;
    for ch in stripped.bytes() {
        let val: u32 = match ch {
            b'A'..=b'Z' => (ch - b'A') as u32,
            b'a'..=b'z' => (ch - b'a' + 26) as u32,
            b'0'..=b'9' => (ch - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        accum = (accum << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push(((accum >> bits) & 0xFF) as u8);
        }
    }
    // Reject dangling non-zero bits (invalid base64 length % 4 == 1).
    if stripped.len() % 4 == 1 {
        return None;
    }
    Some(buf)
}

/// Simple ASCII case-insensitive comparison.
pub(crate) fn cmp_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}
