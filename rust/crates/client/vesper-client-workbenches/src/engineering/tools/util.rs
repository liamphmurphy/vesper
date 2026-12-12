//! Shared utilities for `domains/engineering/tools`.

/// Percent-encodes a single URL path segment matching Swift's `APIPath.escape`
/// (RFC 3986 unreserved characters only: `A-Z a-z 0-9 - . _ ~`).
pub(crate) fn percent_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Converts a civil date `(y, m, d)` to days since Unix epoch (`1970-01-01`).
fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m64 = u64::from(m);
    let d64 = u64::from(d);
    let doy = (153 * (if m64 > 2 { m64 - 3 } else { m64 + 9 }) + 2) / 5 + d64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe as i64 - 719_468)
}

/// Converts days since Unix epoch (`1970-01-01`) to `(year, month, day)`.
#[cfg(test)]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

/// Parses an RFC 3339 / ISO 8601 timestamp string into Unix epoch milliseconds.
pub(crate) fn parse_iso8601_to_unix_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(&b'T' | &b't' | &b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut idx = 19usize;
    let mut millis: i64 = 0;
    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        let frac_start = idx;
        while let Some(&b) = bytes.get(idx) {
            if b.is_ascii_digit() {
                idx += 1;
            } else {
                break;
            }
        }
        let frac = s.get(frac_start..idx)?;
        if frac.is_empty() {
            return None;
        }
        let mut ms_val: i64 = 0;
        let mut digits = 0usize;
        for ch in frac.chars() {
            if digits < 3 {
                ms_val = ms_val * 10 + i64::from(ch.to_digit(10)?);
                digits += 1;
            }
        }
        while digits < 3 {
            ms_val *= 10;
            digits += 1;
        }
        millis = ms_val;
    }

    let tz = s.get(idx..)?;
    let offset_secs: i64 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() == 6 && (tz.starts_with('+') || tz.starts_with('-')) {
        let sign: i64 = if tz.starts_with('+') { 1 } else { -1 };
        if tz.as_bytes().get(3) != Some(&b':') {
            return None;
        }
        let oh: i64 = tz.get(1..3)?.parse().ok()?;
        let om: i64 = tz.get(4..6)?.parse().ok()?;
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else if tz.len() == 5 && (tz.starts_with('+') || tz.starts_with('-')) {
        let sign: i64 = if tz.starts_with('+') { 1 } else { -1 };
        let oh: i64 = tz.get(1..3)?.parse().ok()?;
        let om: i64 = tz.get(3..5)?.parse().ok()?;
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_secs)?;
    secs.checked_mul(1000)?.checked_add(millis)
}

/// Formats a Unix epoch timestamp (in seconds) as `yyyyMMdd-HHmmss` in UTC.
#[cfg(test)]
pub(crate) fn format_utc_compact(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let sod = epoch_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

/// Formats a Unix epoch timestamp (in milliseconds) as `yyyy-MM-ddTHH:mm:ss.SSSZ`.
#[cfg(test)]
pub(crate) fn format_iso8601_millis(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1000);
    let ms = epoch_ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

/// Standard Base64 decoder (ignores ASCII whitespace). Returns `None` on invalid input.
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        vals.push(b);
    }
    if !vals.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for &[b0, b1, c_byte, d_byte] in vals.as_chunks::<4>().0 {
        let a = b64_val(b0)?;
        let b = b64_val(b1)?;
        out.push((a << 2) | (b >> 4));
        if c_byte != b'=' {
            let c = b64_val(c_byte)?;
            out.push((b << 4) | (c >> 2));
            if d_byte != b'=' {
                let d = b64_val(d_byte)?;
                out.push((c << 6) | d);
            }
        } else if d_byte != b'=' {
            return None;
        }
    }
    Some(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encodes_unreserved_only() {
        assert_eq!(percent_encode_segment("a/b c~-._"), "a%2Fb%20c~-._");
    }

    #[test]
    fn iso8601_and_utc_formatting_roundtrip() {
        let epoch_secs = 1_794_809_730i64;
        assert_eq!(format_utc_compact(epoch_secs), "20261116-061530");
        let iso = format_iso8601_millis(epoch_secs * 1000);
        assert_eq!(iso, "2026-11-16T06:15:30.000Z");
        assert_eq!(parse_iso8601_to_unix_ms(&iso), Some(epoch_secs * 1000));
        assert_eq!(
            parse_iso8601_to_unix_ms("2026-11-16T08:15:30+02:00"),
            Some(epoch_secs * 1000)
        );
        assert_eq!(parse_iso8601_to_unix_ms("not-a-date"), None);
    }

    #[test]
    fn base64_decodes_valid_and_rejects_invalid() {
        assert_eq!(
            base64_decode("aGVsbG8=").as_deref(),
            Some(b"hello".as_slice())
        );
        assert_eq!(base64_decode("").as_deref(), Some(b"".as_slice()));
        assert_eq!(base64_decode("!!!"), None);
    }
}
