//! Shared RFC 3339 date parsing/formatting, civil calendar math, URL path-segment escaping,
//! and word capitalization helpers for `domains/personal/comms`.

/// Converts a proleptic Gregorian civil date `(year, month, day)` to days since 1970-01-01.
/// Howard Hinnant's algorithm.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Converts days since 1970-01-01 to proleptic Gregorian `(year, month, day)`.
/// Howard Hinnant's algorithm.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

pub(crate) fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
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

pub(crate) fn is_valid_ymd(year: i64, month: u32, day: u32) -> bool {
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

/// 0 = Sunday, 1 = Monday, ..., 6 = Saturday. (1970-01-01 was Thursday = 4.)
pub(crate) fn weekday_short(days_since_epoch: i64) -> &'static str {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let idx = (days_since_epoch + 4).rem_euclid(7) as usize;
    NAMES.get(idx).copied().unwrap_or("Sun")
}

pub(crate) fn month_short(month: u32) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    month
        .checked_sub(1)
        .and_then(|i| NAMES.get(i as usize).copied())
        .unwrap_or("Jan")
}

/// Parses an RFC 3339 / ISO 8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM|±HHMM)`)
/// into Unix epoch seconds as `f64`.
pub(crate) fn parse_rfc3339(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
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

    if !is_valid_ymd(year, month, day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut pos = 19usize;
    let mut frac = 0.0_f64;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        let mut scale = 0.1_f64;
        while let Some(&b) = bytes.get(pos) {
            if b.is_ascii_digit() {
                frac += f64::from(b - b'0') * scale;
                scale *= 0.1;
                pos += 1;
            } else {
                break;
            }
        }
        if pos == frac_start {
            return None;
        }
    }

    let tz_offset_secs: i64 = match bytes.get(pos) {
        Some(b'Z' | b'z') => {
            pos += 1;
            0
        }
        Some(&sign @ (b'+' | b'-')) => {
            pos += 1;
            let tz_hour: i64 = s.get(pos..pos + 2)?.parse().ok()?;
            pos += 2;
            if bytes.get(pos) == Some(&b':') {
                pos += 1;
            }
            let tz_min: i64 = s.get(pos..pos + 2)?.parse().ok()?;
            pos += 2;
            if tz_hour > 23 || tz_min > 59 {
                return None;
            }
            let total = tz_hour * 3600 + tz_min * 60;
            if sign == b'-' { -total } else { total }
        }
        _ => return None,
    };

    if pos != bytes.len() {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - tz_offset_secs;
    Some(secs as f64 + frac)
}

/// Formats Unix epoch seconds as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub(crate) fn format_iso8601_utc(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let rem = epoch_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Formats a Unix timestamp in a fixed timezone offset as `"h:mm a"` (e.g. `"9:00 AM"`, `"2:15 PM"`).
pub(crate) fn format_time_12h(epoch_secs: i64, tz_offset_secs: i64) -> String {
    let local = epoch_secs + tz_offset_secs;
    let rem = local.rem_euclid(86_400);
    let h24 = rem / 3600;
    let min = (rem % 3600) / 60;
    let period = if h24 < 12 { "AM" } else { "PM" };
    let h12 = match h24 % 12 {
        0 => 12,
        other => other,
    };
    format!("{h12}:{min:02} {period}")
}

/// Formats a Unix timestamp in a fixed timezone offset as `"MMM d"` (e.g. `"Nov 30"`).
pub(crate) fn format_mmm_d(epoch_secs: i64, tz_offset_secs: i64) -> String {
    let local_days = (epoch_secs + tz_offset_secs).div_euclid(86_400);
    let (_year, month, day) = civil_from_days(local_days);
    format!("{} {day}", month_short(month))
}

/// Formats a Unix timestamp in a fixed timezone offset as `"EEE, MMM d"` (e.g. `"Sun, Dec 6"`).
pub(crate) fn format_eee_mmm_d(epoch_secs: i64, tz_offset_secs: i64) -> String {
    let local_days = (epoch_secs + tz_offset_secs).div_euclid(86_400);
    let (_year, month, day) = civil_from_days(local_days);
    format!(
        "{}, {} {day}",
        weekday_short(local_days),
        month_short(month)
    )
}

/// Formats a Unix timestamp in a fixed timezone offset as `"YYYY-MM-DD"`.
pub(crate) fn format_day_key(epoch_secs: i64, tz_offset_secs: i64) -> String {
    let local_days = (epoch_secs + tz_offset_secs).div_euclid(86_400);
    let (year, month, day) = civil_from_days(local_days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Parses a `"YYYY-MM-DD"` day key into `(year, month, day)` if valid.
pub(crate) fn parse_day_key(day_key: &str) -> Option<(i64, u32, u32)> {
    let mut parts = day_key.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !is_valid_ymd(year, month, day) {
        return None;
    }
    Some((year, month, day))
}

/// Percent-encodes a single URL path segment using RFC 3986 unreserved characters
/// (`A-Z`, `a-z`, `0-9`, `-`, `.`, `_`, `~`), matching `APIPath.escape`.
pub(crate) fn percent_encode_path_segment(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Replaces the path and strips query/fragment on a `base_url` string, matching
/// `URLComponents(url: baseURL)` with `percentEncodedPath = encodedPath; percentEncodedQuery = nil`.
pub(crate) fn build_api_url(base_url: &str, encoded_path: &str) -> String {
    let trimmed = base_url.trim();
    if let Some(scheme_pos) = trimmed.find("://") {
        let after_scheme = &trimmed[scheme_pos + 3..];
        let auth_end = after_scheme
            .find(['/', '?', '#'])
            .map_or(trimmed.len(), |idx| scheme_pos + 3 + idx);
        let origin = &trimmed[..auth_end];
        return format!("{origin}{encoded_path}");
    }
    let base_trimmed = trimmed.trim_end_matches('/');
    format!("{base_trimmed}{encoded_path}")
}

/// Matches Swift's `String.capitalized`: uppercases the first character of each word
/// and lowercases subsequent characters within the word.
pub(crate) fn capitalize_words(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_word = false;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if in_word {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            } else {
                for uc in ch.to_uppercase() {
                    out.push(uc);
                }
                in_word = true;
            }
        } else {
            out.push(ch);
            in_word = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parse_and_format_roundtrip() {
        let secs = parse_rfc3339("2026-11-29T09:00:00Z").unwrap();
        assert_eq!(format_iso8601_utc(secs as i64), "2026-11-29T09:00:00Z");
        assert_eq!(format_time_12h(secs as i64, 0), "9:00 AM");
        assert_eq!(format_mmm_d(secs as i64, 0), "Nov 29");
        assert_eq!(format_eee_mmm_d(secs as i64, 0), "Sun, Nov 29");

        let frac = parse_rfc3339("2026-11-29T21:59:58.123456Z").unwrap();
        assert!((frac - (secs + 12.0 * 3600.0 + 59.0 * 60.0 + 58.123456)).abs() < 1e-5);

        let with_tz = parse_rfc3339("2026-11-29T01:00:00-08:00").unwrap();
        assert!((with_tz - secs).abs() < 1e-9);
    }

    #[test]
    fn percent_encoding_and_url_builder() {
        assert_eq!(
            percent_encode_path_segment("Low Priority"),
            "Low%20Priority"
        );
        assert_eq!(percent_encode_path_segment("2.1"), "2.1");
        assert_eq!(
            build_api_url(
                "http://127.0.0.1:8080/old?x=1",
                "/api/v1/mail/messages/Low%20Priority/42/attachments/2.1"
            ),
            "http://127.0.0.1:8080/api/v1/mail/messages/Low%20Priority/42/attachments/2.1"
        );
    }

    #[test]
    fn capitalize_words_matches_swift() {
        assert_eq!(capitalize_words("custom state"), "Custom State");
        assert_eq!(capitalize_words("active"), "Active");
        assert_eq!(capitalize_words("HELLO WORLD"), "Hello World");
    }
}
