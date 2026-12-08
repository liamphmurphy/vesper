//! Time-zone-aware recurring task schedules (daily, weekly, monthly, 5-field
//! cron). Ported from `server/internal/runs/schedule.go`.

use std::collections::HashSet;

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

/// When a task runs, in its own time zone, so 8:00 AM stays 8:00 AM across
/// daylight saving changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub frequency: String,
    /// 0 is Sunday; weekly.
    #[serde(default)]
    pub weekdays: Vec<i32>,
    /// Monthly; shorter months use their last day.
    #[serde(default)]
    pub month_day: i32,
    /// `HH:MM` (24-hour).
    #[serde(default)]
    pub at_time: String,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub cron: String,
}

impl Schedule {
    fn location(&self) -> Result<Tz, AppError> {
        if self.timezone.is_empty() {
            return Err(AppError::invalid("timezone", "choose a time zone"));
        }
        self.timezone
            .parse::<Tz>()
            .map_err(|_| AppError::invalid("timezone", "unknown time zone"))
    }

    /// Reports a schedule that could never run.
    pub fn validate(&self) -> Result<(), AppError> {
        let _ = self.next(Utc::now())?;
        Ok(())
    }

    /// Returns the first run strictly after `after`.
    pub fn next(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>, AppError> {
        let tz = self.location()?;
        let local = after.with_timezone(&tz);
        if self.frequency == "cron" {
            return next_cron(&self.cron, local);
        }
        let (hour, minute) = clock_of(&self.at_time)?;
        if self.frequency == "weekly" && self.weekdays.is_empty() {
            return Err(AppError::invalid("weekdays", "pick at least one day"));
        }
        if self.frequency == "monthly" && (self.month_day < 1 || self.month_day > 31) {
            return Err(AppError::invalid("month_day", "must be 1–31"));
        }
        let base_date = local.date_naive();
        for i in 0..400_i64 {
            let Some(date) = base_date.checked_add_signed(Duration::days(i)) else {
                break;
            };
            let day = local_wall_time(tz, date, hour, minute);
            if day.with_timezone(&Utc) <= after {
                continue;
            }
            match self.frequency.as_str() {
                "daily" => return Ok(day.with_timezone(&Utc)),
                "weekly" => {
                    let dow = day.weekday().num_days_from_sunday() as i32;
                    if self.weekdays.contains(&dow) {
                        return Ok(day.with_timezone(&Utc));
                    }
                }
                "monthly" => {
                    let last = last_day_of_month(day.year(), day.month()) as i32;
                    if day.day() as i32 == self.month_day.min(last) {
                        return Ok(day.with_timezone(&Utc));
                    }
                }
                _ => {
                    return Err(AppError::invalid(
                        "frequency",
                        "must be daily, weekly, monthly or cron",
                    ));
                }
            }
        }
        Err(AppError::invalid("frequency", "this schedule never runs"))
    }
}

fn clock_of(at: &str) -> Result<(u32, u32), AppError> {
    let t = NaiveTime::parse_from_str(at, "%H:%M")
        .map_err(|_| AppError::invalid("at_time", "use a 24-hour time like 08:30"))?;
    // Ensure strict HH:MM format (5 bytes) like Go's time.Parse("15:04", at).
    if at.len() != 5 {
        return Err(AppError::invalid(
            "at_time",
            "use a 24-hour time like 08:30",
        ));
    }
    Ok((t.hour(), t.minute()))
}

fn last_day_of_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

/// Resolves a wall-clock date+time in `tz`, matching Go's `time.Date` behavior
/// around DST gaps/overlaps (earliest for ambiguous, shifted forward on spring
/// forward gaps).
fn local_wall_time(tz: Tz, date: NaiveDate, hour: u32, minute: u32) -> DateTime<Tz> {
    let naive = date.and_hms_opt(hour, minute, 0).unwrap_or_default();
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt,
        chrono::LocalResult::Ambiguous(first, _) => first,
        chrono::LocalResult::None => {
            // Spring-forward gap: advance by 1 hour (matches Go's wall clock shift).
            let shifted = naive + Duration::hours(1);
            tz.from_local_datetime(&shifted)
                .earliest()
                .unwrap_or_else(|| Utc::now().with_timezone(&tz))
        }
    }
}

fn cron_field(field: &str, low: i32, high: i32) -> Result<HashSet<i32>, String> {
    let mut out = HashSet::new();
    for part in field.split(',') {
        let (rng, step_text, stepped) = match part.split_once('/') {
            Some((r, s)) => (r, s, true),
            None => (part, "", false),
        };
        let step: i32 = if stepped {
            let n = step_text
                .parse::<i32>()
                .map_err(|_| format!("bad step in {part:?}"))?;
            if n < 1 {
                return Err(format!("bad step in {part:?}"));
            }
            n
        } else {
            1
        };
        let (from, to) = if rng == "*" {
            (low, high)
        } else if let Some((a, b)) = rng.split_once('-') {
            let from = a
                .parse::<i32>()
                .map_err(|_| format!("bad value {part:?}"))?;
            let to = b
                .parse::<i32>()
                .map_err(|_| format!("bad value {part:?}"))?;
            (from, to)
        } else {
            let from = rng
                .parse::<i32>()
                .map_err(|_| format!("bad value {part:?}"))?;
            let to = if stepped { high } else { from };
            (from, to)
        };
        if from < low || to > high || from > to {
            return Err(format!("{part:?} is out of range"));
        }
        let mut v = from;
        while v <= to {
            out.insert(v);
            v += step;
        }
    }
    Ok(out)
}

fn next_cron(expr: &str, after: DateTime<Tz>) -> Result<DateTime<Utc>, AppError> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(AppError::invalid(
            "cron",
            "use five fields: minute hour day month weekday",
        ));
    }
    let ranges = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
    let mut sets: [HashSet<i32>; 5] = Default::default();
    for (i, f) in fields.iter().enumerate() {
        sets[i] =
            cron_field(f, ranges[i].0, ranges[i].1).map_err(|e| AppError::invalid("cron", e))?;
    }
    if sets[4].contains(&7) {
        sets[4].insert(0);
    }
    // Classic cron: when both day fields are restricted, either may match.
    let dom_any = fields[2] == "*";
    let dow_any = fields[4] == "*";

    let tz = after.timezone();
    // Truncate to minute and step +1 minute.
    let after_utc = after.with_timezone(&Utc);
    let truncated_secs = after_utc.timestamp() - (after_utc.timestamp().rem_euclid(60));
    let start_utc = DateTime::<Utc>::from_timestamp(truncated_secs + 60, 0).unwrap_or(after_utc);
    let mut t = start_utc.with_timezone(&tz);
    let limit_date = after.date_naive() + Duration::days(366 * 2 + 1);

    while t.date_naive() <= limit_date {
        let dom = sets[2].contains(&(t.day() as i32));
        let dow = sets[4].contains(&(t.weekday().num_days_from_sunday() as i32));
        let day_match = (dom && dow) || (!dom_any && !dow_any && (dom || dow));
        if !sets[3].contains(&(t.month() as i32)) || !day_match {
            let Some(next_date) = t.date_naive().succ_opt() else {
                break;
            };
            t = local_wall_time(tz, next_date, 0, 0);
            continue;
        }
        if sets[1].contains(&(t.hour() as i32)) && sets[0].contains(&(t.minute() as i32)) {
            return Ok(t.with_timezone(&Utc));
        }
        t = (t.with_timezone(&Utc) + Duration::minutes(1)).with_timezone(&tz);
    }
    Err(AppError::invalid("cron", "this schedule never runs"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;

    fn at_la(s: &str) -> DateTime<Utc> {
        let tz: Tz = "America/Los_Angeles".parse().unwrap();
        let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        tz.from_local_datetime(&naive)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn schedule_next_cases() {
        let cases = [
            (
                "daily later today",
                Schedule {
                    frequency: "daily".into(),
                    at_time: "17:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:00",
                "2026-11-08 17:00",
            ),
            (
                "daily already passed",
                Schedule {
                    frequency: "daily".into(),
                    at_time: "08:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:00",
                "2026-11-09 08:00",
            ),
            (
                "exact time is not after",
                Schedule {
                    frequency: "daily".into(),
                    at_time: "09:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:00",
                "2026-11-09 09:00",
            ),
            (
                "weekly monday",
                Schedule {
                    frequency: "weekly".into(),
                    weekdays: vec![1],
                    at_time: "08:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:00",
                "2026-11-09 08:00",
            ),
            (
                "monthly clamps to last day",
                Schedule {
                    frequency: "monthly".into(),
                    month_day: 31,
                    at_time: "09:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:00",
                "2026-11-30 09:00",
            ),
            (
                "keeps wall clock across dst",
                Schedule {
                    frequency: "daily".into(),
                    at_time: "08:00".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-10-31 09:00",
                "2026-11-01 08:00",
            ),
            (
                "cron weekdays",
                Schedule {
                    frequency: "cron".into(),
                    cron: "30 18 * * 1-5".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-07 09:00",
                "2026-11-09 18:30",
            ),
            (
                "cron step",
                Schedule {
                    frequency: "cron".into(),
                    cron: "*/15 * * * *".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-08 09:01",
                "2026-11-08 09:15",
            ),
            (
                "cron sunday as 7",
                Schedule {
                    frequency: "cron".into(),
                    cron: "0 9 * * 7".into(),
                    timezone: "America/Los_Angeles".into(),
                    ..Default::default()
                },
                "2026-11-09 09:00",
                "2026-11-15 09:00",
            ),
        ];
        for (name, sched, from, want) in cases {
            let got = sched
                .next(at_la(from))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(got, at_la(want), "case {name}");
        }
    }

    #[test]
    fn invalid_schedules_rejected() {
        let bad = [
            Schedule {
                frequency: "cron".into(),
                cron: "* * *".into(),
                timezone: "UTC".into(),
                ..Default::default()
            },
            Schedule {
                frequency: "cron".into(),
                cron: "61 * * * *".into(),
                timezone: "UTC".into(),
                ..Default::default()
            },
            Schedule {
                frequency: "weekly".into(),
                at_time: "08:00".into(),
                timezone: "UTC".into(),
                ..Default::default()
            },
            Schedule {
                frequency: "daily".into(),
                at_time: "25:00".into(),
                timezone: "UTC".into(),
                ..Default::default()
            },
            Schedule {
                frequency: "daily".into(),
                at_time: "08:00".into(),
                timezone: "Mars/Base".into(),
                ..Default::default()
            },
            Schedule {
                frequency: "cron".into(),
                cron: "0 0 31 2 *".into(),
                timezone: "UTC".into(),
                ..Default::default()
            },
        ];
        for s in bad {
            assert!(s.validate().is_err(), "{s:?} should be invalid");
        }
    }
}
