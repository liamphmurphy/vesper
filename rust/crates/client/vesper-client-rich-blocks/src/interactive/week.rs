//! `week`: a few days laid out as hour columns, with fixed events and slots the person can add.
//!
//! Only the fence body is read here, and the start checked to be a day. Placing the items needs
//! the block's time zone (DST, the zone database) and the shell's calendar, so the shell turns
//! these texts into dates and lays out the hours itself.

use super::json::{self, Object};
use crate::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbWeek {
    pub title: Option<String>,
    /// The start as written; its first ten characters are a yyyy-MM-dd day.
    pub start: String,
    /// The zone identifier as written; the shell falls back to its own for a missing or
    /// unknown one.
    pub time_zone: Option<String>,
    /// 1 to 7.
    pub days: i64,
    pub day_start_hour: i64,
    pub day_end_hour: i64,
    pub events: Vec<RbWeekEntry>,
    pub suggestions: Vec<RbWeekEntry>,
}

/// An event or suggestion with a title and a start; whether its times make sense is the shell's
/// to decide.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbWeekEntry {
    /// The entry's position among its list's objects, counting dropped ones, so an added slot
    /// keeps its key ("s1") however the entries before it parse.
    pub index: i64,
    pub title: String,
    pub start: String,
    pub end: Option<String>,
    pub note: Option<String>,
    /// Flagged `allDay` (or `all_day`); a bare-date start is all-day without the flag.
    pub all_day: bool,
}

#[uniffi::export]
pub fn parse_rb_week(source: String) -> Result<RbWeek, RbError> {
    let obj = json::object(&source, "week")?;
    let Some(start) = json::string(&obj, &["start", "startDate"]) else {
        return Err(RbError::invalid(
            "A week block needs a start date (yyyy-MM-dd).",
        ));
    };
    if !is_day(&start.chars().take(10).collect::<String>()) {
        return Err(RbError::invalid(
            "This week block's start isn't a yyyy-MM-dd date.",
        ));
    }
    let days = json::int(&obj, &["days"]).unwrap_or(7).clamp(1, 7);
    let mut start_hour = json::int(&obj, &["dayStartHour"]).unwrap_or(8).clamp(0, 23);
    let mut end_hour = json::int(&obj, &["dayEndHour"]).unwrap_or(18).clamp(1, 24);
    if end_hour <= start_hour {
        (start_hour, end_hour) = (8, 18);
    }
    Ok(RbWeek {
        title: json::string(&obj, &["title"]),
        start,
        time_zone: json::string(&obj, &["timezone", "timeZone"]),
        days,
        day_start_hour: start_hour,
        day_end_hour: end_hour,
        events: entries(&obj, "events"),
        suggestions: entries(&obj, "suggestions"),
    })
}

/// Whether the text is a yyyy-MM-dd day that exists, as the shell's Gregorian calendar reads it
/// (Julian leap years before 1582, as Foundation's calendar counts them).
fn is_day(text: &str) -> bool {
    let trimmed = text.trim_matches(|c| c == ' ' || c == '\t');
    let parts: Vec<&str> = trimmed.split('-').filter(|p| !p.is_empty()).collect();
    let [y, m, d] = parts.as_slice() else {
        return false;
    };
    if y.chars().count() != 4 {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<i64>(), m.parse::<i64>(), d.parse::<i64>()) else {
        return false;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return false;
    }
    let leap = if y < 1582 {
        y % 4 == 0
    } else {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    };
    let month_days = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    d <= month_days
}

fn entries(obj: &Object, key: &str) -> Vec<RbWeekEntry> {
    json::objects(obj, &[key])
        .into_iter()
        .enumerate()
        .filter_map(|(i, raw)| {
            Some(RbWeekEntry {
                index: i as i64,
                title: json::string(raw, &["title"])?,
                start: json::string(raw, &["start"])?,
                end: json::string(raw, &["end"]),
                note: json::string(raw, &["note"]),
                all_day: json::bool(raw, &["allDay", "all_day"]) == Some(true),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Focus blocks for next week","start":"2026-12-07","days":5,"timezone":"America/Los_Angeles","dayStartHour":8,"dayEndHour":19,"events":[{"title":"Standup","start":"2026-12-07T09:30","end":"2026-12-07T09:45"},{"title":"1:1 with Julia","start":"2026-12-08T11:00","end":"2026-12-08T11:30"},{"title":"Team offsite","start":"2026-12-11","allDay":true}],"suggestions":[{"title":"Deep work: rich blocks","start":"2026-12-08T13:00","end":"2026-12-08T15:00","note":"Longest free stretch that day"},{"title":"Review PRs","start":"2026-12-10T09:00","end":"2026-12-10T10:00"}]}"#;

    fn week(code: &str) -> Result<RbWeek, String> {
        parse_rb_week(code.into()).map_err(|e| e.to_string())
    }

    fn titles(entries: &[RbWeekEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn refuses_a_start_that_isnt_a_day() {
        let bad = "This week block's start isn't a yyyy-MM-dd date.";
        for start in [
            "2026-13-01",
            "2026-02-29",
            "26-12-07",
            "next week",
            "2026-04-31",
        ] {
            assert_eq!(
                week(&format!(r#"{{"start":"{start}"}}"#)).unwrap_err(),
                bad,
                "{start}"
            );
        }
        for start in ["2024-02-29", "2026-12-07T09:00", " 2026-12-07"] {
            assert!(
                week(&format!(r#"{{"start":"{start}"}}"#)).is_ok(),
                "{start}"
            );
        }
        assert!(is_day("1500-02-29"));
        assert!(!is_day("1900-02-29"));
    }

    #[test]
    fn reads_the_playbook_example() {
        let spec = week(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Focus blocks for next week"));
        assert_eq!(spec.start, "2026-12-07");
        assert_eq!(spec.days, 5);
        assert_eq!(spec.time_zone.as_deref(), Some("America/Los_Angeles"));
        assert_eq!((spec.day_start_hour, spec.day_end_hour), (8, 19));
        assert_eq!(
            titles(&spec.events),
            ["Standup", "1:1 with Julia", "Team offsite"]
        );
        assert_eq!(
            spec.events.iter().map(|e| e.all_day).collect::<Vec<_>>(),
            [false, false, true]
        );
        assert_eq!(spec.events[2].end, None);
        assert_eq!(
            titles(&spec.suggestions),
            ["Deep work: rich blocks", "Review PRs"]
        );
        assert_eq!(
            spec.suggestions[0].note.as_deref(),
            Some("Longest free stretch that day")
        );
        assert_eq!(spec.suggestions[0].end.as_deref(), Some("2026-12-08T15:00"));
    }

    #[test]
    fn drops_untitled_entries_but_keeps_their_positions() {
        let spec = week(
            r#"{"start":"2026-12-07","events":[{"start":"2026-12-08T10:00","end":"2026-12-08T11:00"},"x",{"title":"No start"},{"title":"Kept","start":"2026-12-08","all_day":true}]}"#,
        )
        .unwrap();
        assert_eq!(titles(&spec.events), ["Kept"]);
        assert_eq!(
            spec.events[0].index, 2,
            "the string isn't counted, the objects are"
        );
        assert!(spec.events[0].all_day);
    }

    #[test]
    fn clamps_days_and_hours() {
        let spec = week(r#"{"start":"2026-12-07","timezone":"Nowhere/City"}"#).unwrap();
        assert_eq!(spec.time_zone.as_deref(), Some("Nowhere/City"));
        assert_eq!(spec.days, 7);
        assert_eq!((spec.day_start_hour, spec.day_end_hour), (8, 18));

        let spec =
            week(r#"{"start":"2026-12-07","days":0,"dayStartHour":30,"dayEndHour":40}"#).unwrap();
        assert_eq!(spec.days, 1);
        assert_eq!((spec.day_start_hour, spec.day_end_hour), (23, 24));
        let spec =
            week(r#"{"start":"2026-12-07","days":"12","dayStartHour":20,"dayEndHour":9}"#).unwrap();
        assert_eq!(spec.days, 7);
        assert_eq!(
            (spec.day_start_hour, spec.day_end_hour),
            (8, 18),
            "an end before the start falls back to the defaults"
        );
    }

    #[test]
    fn needs_a_start() {
        assert_eq!(
            week(r#"{"days":3}"#).unwrap_err(),
            "A week block needs a start date (yyyy-MM-dd)."
        );
        assert_eq!(
            week(r#"{"start":"2026-12-07T08:00"}"#).unwrap().start,
            "2026-12-07T08:00"
        );
    }
}
