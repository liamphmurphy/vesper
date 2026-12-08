//! Quiet-hours check, ported privately from `InQuietHours` and `parseHHMM` in
//! `server/internal/msgbridge/security.go` until msgbridge is ported.

use chrono::{DateTime, TimeZone, Timelike};

/// Whether `now`'s wall-clock time in its own zone falls within
/// `[start, end)`. Supports overnight windows such as 22:00 → 07:00; an
/// unparsable or empty window is never quiet.
pub(super) fn in_quiet_hours<Tz: TimeZone>(
    now: &DateTime<Tz>,
    start_hhmm: &str,
    end_hhmm: &str,
) -> bool {
    let (Some(start), Some(end)) = (parse_hhmm(start_hhmm), parse_hhmm(end_hhmm)) else {
        return false;
    };
    if start == end {
        return false;
    }
    let cur = now.hour() * 60 + now.minute();
    if start < end {
        cur >= start && cur < end
    } else {
        cur >= start || cur < end
    }
}

/// Minutes past midnight of `H:M`, read as Go's `fmt.Sscanf("%d:%d")` does:
/// leading spaces and a sign are allowed before each number, and anything
/// after the minutes is ignored.
fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, rest) = scan_int(s.trim())?;
    let rest = rest.strip_prefix(':')?;
    let (m, _) = scan_int(rest)?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    u32::try_from(h * 60 + m).ok()
}

/// One `%d` verb: optional spaces, optional sign, at least one digit.
fn scan_int(s: &str) -> Option<(i64, &str)> {
    let s = s.trim_start_matches([' ', '\t', '\r']);
    let sign_len = usize::from(s.starts_with(['+', '-']));
    let digits = s[sign_len..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let end = sign_len + digits;
    Some((s[..end].parse().ok()?, &s[end..]))
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    #[test]
    fn overnight_window() {
        let night = Utc.with_ymd_and_hms(2026, 12, 2, 23, 30, 0).unwrap();
        let day = Utc.with_ymd_and_hms(2026, 12, 2, 14, 0, 0).unwrap();
        assert!(in_quiet_hours(&night, "22:00", "07:00"));
        assert!(!in_quiet_hours(&day, "22:00", "07:00"));
    }

    #[test]
    fn same_day_window_and_bad_input() {
        let t = Utc.with_ymd_and_hms(2026, 12, 2, 13, 0, 0).unwrap();
        assert!(in_quiet_hours(&t, "12:00", "14:00"));
        assert!(!in_quiet_hours(&t, "14:00", "12:00"));
        assert!(!in_quiet_hours(&t, "12:00", "12:00"));
        assert!(!in_quiet_hours(&t, "", "14:00"));
        assert!(!in_quiet_hours(&t, "24:00", "14:00"));
        assert!(!in_quiet_hours(&t, "noon", "14:00"));
    }

    #[test]
    fn parse_hhmm_like_sscanf() {
        assert_eq!(parse_hhmm("07:00"), Some(420));
        assert_eq!(parse_hhmm(" 7:5 "), Some(425));
        assert_eq!(parse_hhmm("+7:05"), Some(425));
        assert_eq!(parse_hhmm("22:00pm"), Some(1320));
        assert_eq!(parse_hhmm("-1:00"), None);
        assert_eq!(parse_hhmm("7"), None);
        assert_eq!(parse_hhmm("7:60"), None);
    }
}
