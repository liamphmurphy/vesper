//! RFC 3339 timestamp parsing and relative/duration formatting (`APIDate`, `APIDate+Format`).

/// Display classification for `APIDate.timeline`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavTimelineFormat {
    /// Ready-to-display relative label ("just now", "12m ago").
    Literal { text: String },
    /// Same calendar day: format with `"HH:mm"`.
    TimeOnly,
    /// Within 30 days on a different day: format `"MMM d"` and `"HH:mm"` joined by `", "`.
    DayAndTime,
    /// 30 days or older: format with `"MMM d"`.
    DayOnly,
}

/// Display classification for `APIDate.shortAgo`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavShortAgoFormat {
    /// Ready-to-display relative label ("now", "12m", "5h").
    Literal { text: String },
    /// Within 6 days: format with `"EEE"`.
    Weekday,
    /// 6 days or older: format with `"MMM d"`.
    MonthDay,
}

fn parse_digits(b: &[u8], at: usize, count: usize) -> Option<i64> {
    if at + count > b.len() {
        return None;
    }
    let mut value: i64 = 0;
    for &ch in &b[at..at + count] {
        if !ch.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(ch - b'0');
    }
    Some(value)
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

/// Strict RFC 3339 fast-path parser matching Go's `2006-01-02T15:04:05[.fff...](Z|±07:00)`.
/// Fractions are truncated to milliseconds. Lowercase separators or other layouts return `None`.
#[uniffi::export]
pub fn sh_nav_parse_rfc3339(input: String) -> Option<f64> {
    let b = input.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let year = parse_digits(b, 0, 4)?;
    let month = parse_digits(b, 5, 2)?;
    let day = parse_digits(b, 8, 2)?;
    let hour = parse_digits(b, 11, 2)?;
    let minute = parse_digits(b, 14, 2)?;
    let second = parse_digits(b, 17, 2)?;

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
                millis = millis * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        let count = i - start;
        if count == 0 {
            return None;
        }
        for _ in count..count.max(3) {
            millis *= 10;
        }
    }

    if i >= b.len() {
        return None;
    }

    let offset: i64 = match b[i] {
        b'Z' => {
            i += 1;
            0
        }
        b'+' | b'-' => {
            if b.len() != i + 6 || b[i + 3] != b':' {
                return None;
            }
            let oh = parse_digits(b, i + 1, 2)?;
            let om = parse_digits(b, i + 4, 2)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let sign = if b[i] == b'-' { -1 } else { 1 };
            i += 6;
            (oh * 3600 + om * 60) * sign
        }
        _ => return None,
    };

    if i != b.len() {
        return None;
    }

    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds as f64 + millis as f64 / 1000.0)
}

/// Trims fractional seconds longer than 3 digits so `ISO8601DateFormatter` can parse them.
#[uniffi::export]
pub fn sh_nav_trim_fraction(input: String) -> String {
    let Some(dot) = input.find('.') else {
        return input;
    };
    let bytes = input.as_bytes();
    let frac_start = dot + 1;
    let mut end = frac_start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end - frac_start <= 3 {
        return input;
    }
    let mut out = String::with_capacity(input.len() - (end - frac_start - 3));
    out.push_str(&input[..dot + 4]);
    out.push_str(&input[end..]);
    out
}

/// `"now"`, `"42m"`, `"1h 5m"`, `"3h"`, `"2d"`: how long since `epoch_secs`.
#[uniffi::export]
pub fn sh_nav_waited(epoch_secs: f64, now_secs: f64) -> String {
    let minutes = (((now_secs - epoch_secs) as i64) / 60).max(0);
    if minutes < 1 {
        return "now".to_string();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        let rem = minutes % 60;
        if rem != 0 {
            return format!("{hours}h {rem}m");
        }
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}

/// An hour or more elapsed since `epoch_secs`.
#[uniffi::export]
pub fn sh_nav_long_wait(epoch_secs: f64, now_secs: f64) -> bool {
    now_secs - epoch_secs >= 3600.0
}

/// `"40s"`, `"3m"`, `"1h 12m"`: elapsed duration from `since_secs` to `until_secs`.
#[uniffi::export]
pub fn sh_nav_duration(since_secs: f64, until_secs: f64) -> String {
    let seconds = ((until_secs - since_secs) as i64).max(0);
    let minutes = seconds / 60;
    if minutes < 1 {
        return format!("{seconds}s");
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// Classifies `APIDate.timeline` output given elapsed seconds and same-day check.
#[uniffi::export]
pub fn sh_nav_timeline_format(elapsed_secs: f64, same_day: bool) -> ShNavTimelineFormat {
    if elapsed_secs < 3600.0 {
        let text = if elapsed_secs < 60.0 {
            "just now".to_string()
        } else {
            format!("{}m ago", (elapsed_secs / 60.0) as i64)
        };
        return ShNavTimelineFormat::Literal { text };
    }
    if same_day {
        return ShNavTimelineFormat::TimeOnly;
    }
    if elapsed_secs < 30.0 * 86_400.0 {
        ShNavTimelineFormat::DayAndTime
    } else {
        ShNavTimelineFormat::DayOnly
    }
}

/// Classifies `APIDate.shortAgo` output given elapsed seconds.
#[uniffi::export]
pub fn sh_nav_short_ago_format(elapsed_secs: f64) -> ShNavShortAgoFormat {
    let elapsed = elapsed_secs.max(0.0);
    if elapsed < 60.0 {
        return ShNavShortAgoFormat::Literal {
            text: "now".to_string(),
        };
    }
    if elapsed < 3600.0 {
        return ShNavShortAgoFormat::Literal {
            text: format!("{}m", (elapsed / 60.0) as i64),
        };
    }
    if elapsed < 86_400.0 {
        return ShNavShortAgoFormat::Literal {
            text: format!("{}h", (elapsed / 3600.0) as i64),
        };
    }
    if elapsed < 6.0 * 86_400.0 {
        ShNavShortAgoFormat::Weekday
    } else {
        ShNavShortAgoFormat::MonthDay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rfc3339_valid_and_invalid() {
        assert_eq!(
            sh_nav_parse_rfc3339("2026-11-07T12:00:00Z".into()),
            Some(1_794_052_800.0)
        );
        assert_eq!(
            sh_nav_parse_rfc3339("2026-11-07T12:00:00.5Z".into()),
            Some(1_794_052_800.5)
        );
        let ns = sh_nav_parse_rfc3339("2026-11-07T04:00:00.123456789-08:00".into()).unwrap();
        assert!((ns - 1_794_052_800.123).abs() < 1e-6);
        assert_eq!(sh_nav_parse_rfc3339("2026-11-07t12:00:00z".into()), None);
        assert_eq!(sh_nav_parse_rfc3339("yesterday".into()), None);
        assert_eq!(sh_nav_parse_rfc3339("".into()), None);
        assert_eq!(sh_nav_parse_rfc3339("2026-02-29T00:00:00Z".into()), None);
        assert!(sh_nav_parse_rfc3339("2024-02-29T00:00:00Z".into()).is_some());
    }

    #[test]
    fn trim_fraction_cases() {
        assert_eq!(
            sh_nav_trim_fraction("2026-11-07T12:00:00.123456789Z".into()),
            "2026-11-07T12:00:00.123Z"
        );
        assert_eq!(
            sh_nav_trim_fraction("2026-11-07T12:00:00.12Z".into()),
            "2026-11-07T12:00:00.12Z"
        );
        assert_eq!(
            sh_nav_trim_fraction("2026-11-07T12:00:00Z".into()),
            "2026-11-07T12:00:00Z"
        );
    }

    #[test]
    fn waited_and_long_wait() {
        let base = 1_794_052_800.0;
        assert_eq!(sh_nav_waited(base, base), "now");
        assert_eq!(sh_nav_waited(base - 42.0 * 60.0, base), "42m");
        assert_eq!(sh_nav_waited(base - 65.0 * 60.0, base), "1h 5m");
        assert_eq!(sh_nav_waited(base - 180.0 * 60.0, base), "3h");
        assert_eq!(sh_nav_waited(base - 50.0 * 3600.0, base), "2d");
        assert!(sh_nav_long_wait(base - 3600.0, base));
        assert!(!sh_nav_long_wait(base - 59.0 * 60.0, base));
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(sh_nav_duration(100.0, 140.0), "40s");
        assert_eq!(sh_nav_duration(100.0, 280.0), "3m");
        assert_eq!(sh_nav_duration(100.0, 100.0 + 4320.0), "1h 12m");
        assert_eq!(sh_nav_duration(200.0, 100.0), "0s");
    }

    #[test]
    fn timeline_and_short_ago_classification() {
        assert_eq!(
            sh_nav_timeline_format(30.0, true),
            ShNavTimelineFormat::Literal {
                text: "just now".into()
            }
        );
        assert_eq!(
            sh_nav_timeline_format(720.0, true),
            ShNavTimelineFormat::Literal {
                text: "12m ago".into()
            }
        );
        assert_eq!(
            sh_nav_timeline_format(7200.0, true),
            ShNavTimelineFormat::TimeOnly
        );
        assert_eq!(
            sh_nav_timeline_format(7.0 * 86_400.0, false),
            ShNavTimelineFormat::DayAndTime
        );
        assert_eq!(
            sh_nav_timeline_format(31.0 * 86_400.0, false),
            ShNavTimelineFormat::DayOnly
        );

        assert_eq!(
            sh_nav_short_ago_format(30.0),
            ShNavShortAgoFormat::Literal { text: "now".into() }
        );
        assert_eq!(
            sh_nav_short_ago_format(5.0 * 3600.0),
            ShNavShortAgoFormat::Literal { text: "5h".into() }
        );
        assert_eq!(
            sh_nav_short_ago_format(3.0 * 86_400.0),
            ShNavShortAgoFormat::Weekday
        );
        assert_eq!(
            sh_nav_short_ago_format(8.0 * 86_400.0),
            ShNavShortAgoFormat::MonthDay
        );
    }
}
