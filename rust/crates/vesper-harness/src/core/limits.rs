//! Provider exhaustion: whether an error is a usage limit (eligible for
//! fallback) and when it lifts.

use std::sync::LazyLock;

use chrono::{DateTime, Days, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;

use crate::agentdef::re;

const USAGE_LIMIT_MARKERS: [&str; 15] = [
    "rate_limit",
    "usage_limit_reached",
    "insufficient_quota",
    "usage limit",
    "rate limit",
    "rate-limit",
    "quota exceeded",
    "exceeded your quota",
    "exceeded your current quota",
    "resource_exhausted",
    "credit balance is too low",
    "out of extra usage",
    "you've hit your limit",
    "you have hit your limit",
    "hit your session limit",
];

/// Reports provider exhaustion from an error, never ordinary tool output.
pub fn usage_limit(message: &str) -> bool {
    let s = message.to_lowercase();
    USAGE_LIMIT_MARKERS.iter().any(|m| s.contains(m))
}

// Go's RE2 classes are ASCII: \d is [0-9], \s is [\t\n\f\r ] and \b is an
// ASCII word boundary, so the patterns spell them out.
static LIMIT_RESET_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:resets|try again at)[\t\n\f\r ]+([0-9]{1,2})(?::([0-9]{2}))?[\t\n\f\r ]*(am|pm)(?:[\t\n\f\r ]*\(([^)]+)\))?",
    )
});
/// A Gemini google.rpc.RetryInfo as agy prints it:
/// "Details: [map[@type:…RetryInfo retryDelay:41s]]".
static RETRY_DELAY_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"retryDelay["':=\t\n\f\r ]+([0-9]+(?:\.[0-9]+)?)s(?-u:\b)"#));
/// Relative cooldowns such as Antigravity's "quota will reset after 3h12m05s"
/// or "retry in 45s".
static RESET_IN_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:resets?(?:[\t\n\f\r ]+(?:in|after))?|try[\t\n\f\r ]+again[\t\n\f\r ]+in|retry(?:[\t\n\f\r ]+(?:in|after))?)[\t\n\f\r ]+((?:[0-9]+(?:\.[0-9]+)?[\t\n\f\r ]*(?:hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)[\t\n\f\r ]*)+)(?-u:\b)",
    )
});
static RESET_DUR_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)([0-9]+(?:\.[0-9]+)?)[\t\n\f\r ]*(hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)")
});
static RESET_ISO_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?i)(?:resets?(?:[\t\n\f\r ]+at)?|reset_time|resets_at)["':=\t\n\f\r ]+([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2}))"#,
    )
});

/// Total nanoseconds of "3h12m05s"-style text; `None` when nothing parses or
/// the total isn't positive.
fn parse_limit_duration(raw: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let mut any = false;
    for m in RESET_DUR_RE.captures_iter(raw) {
        any = true;
        let n: f64 = m[1].parse().ok()?;
        let unit: f64 = match m[2].to_ascii_lowercase().as_bytes().first() {
            Some(b'h') => 3600e9,
            Some(b'm') => 60e9,
            _ => 1e9,
        };
        // Go converts each term with time.Duration(n * float64(unit)), which
        // truncates toward zero.
        total = total.saturating_add((n * unit) as i64);
    }
    (any && total > 0).then_some(total)
}

/// Reads when a usage limit lifts from the CLI's message, e.g. Claude's
/// "resets 9:20pm (America/Los_Angeles)", Codex's "try again at 11:32 PM", or
/// Gemini/Antigravity's "retryDelay:41s", "reset after 3h12m", or an ISO
/// timestamp. It returns the next such clock time strictly after `now`; a zone
/// that is missing or unknown falls back to `now`'s zone.
pub fn limit_reset<Tz: TimeZone>(msg: &str, now: &DateTime<Tz>) -> Option<DateTime<FixedOffset>> {
    let now_fixed = now.fixed_offset();
    if let Some(m) = RESET_ISO_RE.captures(msg)
        && let Ok(t) = DateTime::parse_from_rfc3339(&m[1])
        && t > now_fixed
    {
        return Some(t);
    }
    if let Some(d) = RETRY_DELAY_RE.captures(msg)
        && let Ok(secs) = d[1].parse::<f64>()
        && secs > 0.0
    {
        return Some(now_fixed + chrono::Duration::nanoseconds((secs * 1e9) as i64));
    }
    if let Some(d) = RESET_IN_RE.captures(msg)
        && let Some(nanos) = parse_limit_duration(&d[1])
    {
        return Some(now_fixed + chrono::Duration::nanoseconds(nanos));
    }
    let m = LIMIT_RESET_RE.captures(msg)?;
    let hour: u32 = m[1].parse().ok()?;
    let min: u32 = m.get(2).map_or(Some(0), |v| v.as_str().parse().ok())?;
    if !(1..=12).contains(&hour) || min > 59 {
        return None;
    }
    let mut hour = hour % 12;
    if m[3].eq_ignore_ascii_case("pm") {
        hour += 12;
    }
    match m
        .get(4)
        .and_then(|z| z.as_str().trim().parse::<chrono_tz::Tz>().ok())
    {
        Some(zone) => next_clock_time(&now.with_timezone(&zone), hour, min, &now_fixed),
        None => next_clock_time(now, hour, min, &now_fixed),
    }
}

/// The next hour:min in `local`'s zone strictly after `now`: today's, or
/// tomorrow's when today's has passed.
fn next_clock_time<Tz: TimeZone>(
    local: &DateTime<Tz>,
    hour: u32,
    min: u32,
    now: &DateTime<FixedOffset>,
) -> Option<DateTime<FixedOffset>> {
    let zone = local.timezone();
    let day = local.date_naive();
    let today = at_local(&zone, day, hour, min)?;
    if today > *now {
        return Some(today);
    }
    at_local(&zone, day.checked_add_days(Days::new(1))?, hour, min)
}

/// A wall-clock time in zone. Go's time.Date picks one of an ambiguous
/// (fall-back) pair and moves a skipped (spring-forward) time forward; the
/// earlier instant and a one-hour shift do the same here.
fn at_local<Tz: TimeZone>(
    zone: &Tz,
    day: NaiveDate,
    hour: u32,
    min: u32,
) -> Option<DateTime<FixedOffset>> {
    let naive: NaiveDateTime = day.and_hms_opt(hour, min, 0)?;
    let t = match zone.from_local_datetime(&naive) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t,
        LocalResult::None => zone
            .from_local_datetime(&(naive + chrono::Duration::hours(1)))
            .earliest()?,
    };
    Some(t.fixed_offset())
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use chrono_tz::America::Los_Angeles;

    use super::*;

    #[test]
    fn limit_reset_cases() {
        let la = Los_Angeles;
        let now = la.with_ymd_and_hms(2026, 11, 6, 15, 0, 0).unwrap();
        let at = |d: u32, h: u32, m: u32| {
            la.with_ymd_and_hms(2026, 11, d, h, m, 0)
                .unwrap()
                .fixed_offset()
        };
        let utc = |d: u32, h: u32, m: u32| {
            Utc.with_ymd_and_hms(2026, 11, d, h, m, 0)
                .unwrap()
                .fixed_offset()
        };
        let plus = |nanos: i64| (now + chrono::Duration::nanoseconds(nanos)).fixed_offset();
        let cases: Vec<(&str, &str, Option<DateTime<FixedOffset>>)> = vec![
            (
                "claude zone and minutes",
                "You've hit your session limit · resets 9:20pm (America/Los_Angeles)",
                Some(at(6, 21, 20)),
            ),
            (
                "claude no minutes",
                "You've hit your session limit · resets 9pm (America/Los_Angeles)",
                Some(at(6, 21, 0)),
            ),
            (
                "claude no zone",
                "limit · resets 9:20pm",
                Some(at(6, 21, 20)),
            ),
            (
                "claude unknown zone",
                "limit · resets 9:20pm (Mars/Olympus)",
                Some(at(6, 21, 20)),
            ),
            ("other zone", "resets 11:30pm (UTC)", Some(utc(6, 23, 30))),
            (
                "codex",
                "You've hit your usage limit. Upgrade or try again at 11:32 PM.",
                Some(at(6, 23, 32)),
            ),
            (
                "earlier than now is tomorrow",
                "resets 9am (America/Los_Angeles)",
                Some(at(7, 9, 0)),
            ),
            ("exactly now is tomorrow", "resets 3pm", Some(at(7, 15, 0))),
            ("midnight", "resets 12am", Some(at(7, 0, 0))),
            ("noon", "resets 12pm", Some(at(7, 12, 0))),
            (
                "gemini retry delay (agy)",
                "Error 429, Message: You exceeded your current quota, please check your plan and billing details., Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.RetryInfo retryDelay:41s]]",
                Some(plus(41_000_000_000)),
            ),
            (
                "gemini retry delay as JSON",
                r#"{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"2.5s"}"#,
                Some(plus(2_500_000_000)),
            ),
            (
                "agy quota reset after duration",
                "Your quota will reset after 3h12m05s.",
                Some(plus((3 * 3600 + 12 * 60 + 5) * 1_000_000_000)),
            ),
            (
                "retry in minutes",
                "Rate limit exceeded, retry after 2 minutes 30 seconds",
                Some(plus(150_000_000_000)),
            ),
            (
                "iso reset timestamp",
                "Quota exhausted, reset_time: 2026-11-06T23:30:00Z",
                Some(utc(6, 23, 30)),
            ),
            ("unparsable", "You've hit your usage limit.", None),
        ];
        for (name, msg, want) in cases {
            assert_eq!(limit_reset(msg, &now), want, "{name}");
        }
    }

    #[test]
    fn usage_limit_markers() {
        assert!(usage_limit("You've hit your session limit · resets 9:20pm"));
        assert!(usage_limit("Credit balance is too low"));
        assert!(usage_limit("Status: RESOURCE_EXHAUSTED"));
        assert!(!usage_limit("Invalid API key"));
    }
}
