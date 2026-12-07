//! `cron`: schedules in plain words. JSON entries, or a crontab. Only reading the expressions
//! lives here; the description and the next runs (which need the clock and time zones) are the
//! shell's.

use std::collections::BTreeSet;

use super::json::{self, Json};
use super::text::{self, swift_int};
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCron {
    pub title: Option<String>,
    /// An IANA time zone name, from the block or a crontab's `CRON_TZ=`/`TZ=` line, unchecked.
    pub timezone: Option<String>,
    pub entries: Vec<RbCronEntry>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCronEntry {
    /// The schedule as written.
    pub schedule: String,
    pub label: Option<String>,
    pub command: Option<String>,
    /// None when the schedule doesn't parse; `error` says why.
    pub parsed: Option<RbCronSchedule>,
    pub error: Option<String>,
}

/// A parsed five-field schedule (or `@reboot`). Each field's values are sorted and distinct.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCronSchedule {
    pub minutes: Vec<i64>,
    pub hours: Vec<i64>,
    pub days_of_month: Vec<i64>,
    pub months: Vec<i64>,
    /// 0 is Sunday; a written 7 is folded into 0.
    pub days_of_week: Vec<i64>,
    /// Whether each field was written starting with `*`. Vixie cron reads these: a day matches
    /// either day field when both are restricted, both of them otherwise; and a job with `*` in
    /// its minute or hour field isn't moved by a DST change.
    pub minute_star: bool,
    pub hour_star: bool,
    pub dom_star: bool,
    pub dow_star: bool,
    pub is_reboot: bool,
}

/// Parses a `cron` fence body.
#[uniffi::export]
pub fn parse_rb_cron(source: String) -> Result<RbCron, RbError> {
    if !json::looks_like_json(&source) {
        return parse_crontab(&source);
    }
    let obj = json::object(&source, "cron")?;
    let entries: Vec<RbCronEntry> = obj
        .get("entries")
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| {
            if let Some(schedule) = item.trimmed_string() {
                return Some(entry(schedule, None, None));
            }
            let e = item.as_object()?;
            let schedule = json::string(e, &["schedule", "expression", "cron"])?;
            Some(entry(
                schedule,
                json::string(e, &["label", "name"]),
                json::string(e, &["command"]),
            ))
        })
        .collect();
    if entries.is_empty() {
        return Err(RbError::invalid(
            "A cron block needs entries, each with a schedule.",
        ));
    }
    Ok(RbCron {
        title: json::string(&obj, &["title"]),
        timezone: json::string(&obj, &["timezone", "timeZone", "tz"]),
        entries,
    })
}

/// Parses one schedule: five fields, a macro (`@daily`) or `@reboot`.
#[uniffi::export]
pub fn parse_rb_cron_schedule(schedule: String) -> Result<RbCronSchedule, RbError> {
    parse_schedule(&schedule)
}

fn entry(schedule: String, label: Option<String>, command: Option<String>) -> RbCronEntry {
    let (parsed, error) = match parse_schedule(&schedule) {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e.to_string())),
    };
    RbCronEntry {
        schedule,
        label,
        command,
        parsed,
        error,
    }
}

/// Crontab lines: five fields or a macro, then the command. Blank lines, `#` comments and
/// `NAME=value` settings are skipped, except `CRON_TZ=` and `TZ=`, which set the time zone.
fn parse_crontab(code: &str) -> Result<RbCron, RbError> {
    let mut entries = Vec::new();
    let mut timezone = None;
    for raw in text::lines(code) {
        let line = text::trimmed(&raw);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(m) = regex!(r"^([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$").captures(&line) {
            if &m[1] == "CRON_TZ" || &m[1] == "TZ" {
                let value = m[2].trim_matches(['"', '\'', ' ']);
                if !value.is_empty() {
                    timezone = Some(value.to_string());
                }
            }
            continue;
        }
        let tokens: Vec<&str> = line
            .split(char::is_whitespace)
            .filter(|t| !t.is_empty())
            .collect();
        let field_count = if tokens.first().is_some_and(|t| t.starts_with('@')) {
            1
        } else {
            tokens.len().min(5)
        };
        let schedule = tokens[..field_count].join(" ");
        let command = tokens[field_count..].join(" ");
        entries.push(entry(
            schedule,
            None,
            (!command.is_empty()).then_some(command),
        ));
    }
    if entries.is_empty() {
        return Err(RbError::invalid(
            "A cron block needs at least one schedule line.",
        ));
    }
    Ok(RbCron {
        title: None,
        timezone,
        entries,
    })
}

const MACROS: [(&str, &str); 7] = [
    ("@yearly", "0 0 1 1 *"),
    ("@annually", "0 0 1 1 *"),
    ("@monthly", "0 0 1 * *"),
    ("@weekly", "0 0 * * 0"),
    ("@daily", "0 0 * * *"),
    ("@midnight", "0 0 * * *"),
    ("@hourly", "0 * * * *"),
];

const MONTH_NAMES: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const DAY_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

fn parse_schedule(text: &str) -> Result<RbCronSchedule, RbError> {
    let trimmed = text::trimmed_all(text);
    let lower = trimmed.to_lowercase();
    if lower == "@reboot" {
        return Ok(RbCronSchedule {
            minutes: vec![],
            hours: vec![],
            days_of_month: vec![],
            months: vec![],
            days_of_week: vec![],
            minute_star: false,
            hour_star: false,
            dom_star: false,
            dow_star: false,
            is_reboot: true,
        });
    }
    let mut expression = trimmed;
    if trimmed.starts_with('@') {
        let Some((_, expanded)) = MACROS.iter().find(|(name, _)| *name == lower) else {
            return Err(RbError::invalid(format!(
                "{trimmed} isn't a cron macro (use @hourly, @daily, @weekly, @monthly, @yearly or @reboot)."
            )));
        };
        expression = expanded;
    }
    let fields: Vec<&str> = expression
        .split(char::is_whitespace)
        .filter(|f| !f.is_empty())
        .collect();
    if fields.len() != 5 {
        return Err(RbError::invalid(format!(
            "A cron schedule has five fields (minute hour day month weekday); this one has {}.",
            fields.len()
        )));
    }
    let minutes = values(fields[0], &Field::plain("minute", 0, 59))?;
    let hours = values(fields[1], &Field::plain("hour", 0, 23))?;
    let doms = values(fields[2], &Field::plain("day of the month", 1, 31))?;
    let months = values(
        fields[3],
        &Field {
            name: "month",
            low: 1,
            high: 12,
            names: &MONTH_NAMES,
            first_name: 1,
        },
    )?;
    let weekdays = values(
        fields[4],
        &Field {
            name: "day of the week",
            low: 0,
            high: 7,
            names: &DAY_NAMES,
            first_name: 0,
        },
    )?;
    let dows: BTreeSet<i64> = weekdays.iter().map(|d| d % 7).collect();
    Ok(RbCronSchedule {
        minutes,
        hours,
        days_of_month: doms,
        months,
        days_of_week: dows.into_iter().collect(),
        minute_star: fields[0].starts_with('*'),
        hour_star: fields[1].starts_with('*'),
        dom_star: fields[2].starts_with('*'),
        dow_star: fields[4].starts_with('*'),
        is_reboot: false,
    })
}

struct Field {
    name: &'static str,
    low: i64,
    high: i64,
    names: &'static [&'static str],
    first_name: i64,
}

impl Field {
    fn plain(name: &'static str, low: i64, high: i64) -> Self {
        Field {
            name,
            low,
            high,
            names: &[],
            first_name: 0,
        }
    }

    fn number(&self, token: &str) -> Result<i64, RbError> {
        if let Some(n) = swift_int(token) {
            if !(self.low..=self.high).contains(&n) {
                return Err(RbError::invalid(format!(
                    "{n} is outside the {} field's {}–{}.",
                    self.name, self.low, self.high
                )));
            }
            return Ok(n);
        }
        let upper = token.to_uppercase();
        if let Some(i) = self.names.iter().position(|n| *n == upper) {
            return Ok(i as i64 + self.first_name);
        }
        Err(RbError::invalid(format!(
            "Can't read \"{token}\" in the {} field.",
            self.name
        )))
    }
}

/// One field's values, sorted: `*`, `5`, `1,15`, `9-17`, `*/15`, `1-30/2`, `5/10`, names.
fn values(field: &str, f: &Field) -> Result<Vec<i64>, RbError> {
    let mut out = BTreeSet::new();
    for part in field.split(',') {
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => match swift_int(step).filter(|s| *s > 0) {
                Some(s) => (base, s),
                None => {
                    return Err(RbError::invalid(format!(
                        "Can't read the step \"{step}\" in the {} field.",
                        f.name
                    )));
                }
            },
            None => (part, 1),
        };
        let (low, high) = if base == "*" {
            // `*` in the weekday field is Sunday to Saturday once; 7 only repeats Sunday.
            (
                f.low,
                if f.name == "day of the week" {
                    6
                } else {
                    f.high
                },
            )
        } else if let Some(dash) = base.find('-').filter(|&d| d > 0) {
            let low = f.number(&base[..dash])?;
            let high = f.number(&base[dash + 1..])?;
            if low > high {
                return Err(RbError::invalid(format!(
                    "The {} range {base} runs backwards.",
                    f.name
                )));
            }
            (low, high)
        } else {
            if base.is_empty() {
                return Err(RbError::invalid(format!(
                    "The {} field has an empty item.",
                    f.name
                )));
            }
            let low = f.number(base)?;
            (low, if part.contains('/') { f.high } else { low })
        };
        let mut v = low;
        while v <= high {
            out.insert(v);
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }
    Ok(out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(s: &str) -> RbCronSchedule {
        parse_rb_cron_schedule(s.into()).unwrap()
    }

    fn schedule_err(s: &str) -> String {
        parse_rb_cron_schedule(s.into()).unwrap_err().to_string()
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = parse_rb_cron(r#"{"title":"Nightly jobs","timezone":"America/Los_Angeles","entries":[{"schedule":"0 3 * * *","label":"Back up","command":"vesper export --out /backups"},{"schedule":"*/15 9-17 * * MON-FRI","label":"Sync mail"}]}"#.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Nightly jobs"));
        assert_eq!(spec.timezone.as_deref(), Some("America/Los_Angeles"));
        let labels: Vec<_> = spec.entries.iter().map(|e| e.label.as_deref()).collect();
        assert_eq!(labels, [Some("Back up"), Some("Sync mail")]);
        assert_eq!(
            spec.entries[0].command.as_deref(),
            Some("vesper export --out /backups")
        );
        let sync = spec.entries[1].parsed.as_ref().unwrap();
        assert_eq!(sync.minutes, [0, 15, 30, 45]);
        assert_eq!(sync.hours, (9..=17).collect::<Vec<_>>());
        assert_eq!(sync.days_of_week, [1, 2, 3, 4, 5]);
        assert!(sync.dom_star && !sync.dow_star && sync.minute_star && !sync.hour_star);
    }

    #[test]
    fn macros_expand() {
        assert_eq!(schedule("@hourly"), schedule("0 * * * *"));
        assert_eq!(schedule(" @DAILY "), schedule("0 0 * * *"));
        assert_eq!(schedule("@weekly").days_of_week, [0]);
        assert_eq!(schedule("@yearly"), schedule("0 0 1 1 *"));
        let reboot = schedule("@reboot");
        assert!(reboot.is_reboot && reboot.minutes.is_empty());
    }

    #[test]
    fn field_parsing() {
        let s = schedule("1-30/10 9-17/4 */10 FEB-APR SUN,SAT");
        assert_eq!(s.minutes, [1, 11, 21]);
        assert_eq!(s.hours, [9, 13, 17]);
        assert_eq!(s.days_of_month, [1, 11, 21, 31]);
        assert_eq!(s.months, [2, 3, 4]);
        assert_eq!(s.days_of_week, [0, 6]);
        assert!(s.dom_star);
        assert!(!s.dow_star);
        assert_eq!(schedule("5/20 * * * *").minutes, [5, 25, 45]);
        assert_eq!(schedule("0 0 * * 5-7").days_of_week, [0, 5, 6]);
        assert_eq!(schedule("0 0 * * 0,7").days_of_week, [0]);
        assert_eq!(schedule("0 0 * * *").days_of_week, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(schedule("0 0 * mar-may *").months, [3, 4, 5]);
        assert_eq!(schedule("0/9223372036854775807 * * * *").minutes, [0]);
    }

    #[test]
    fn schedule_errors() {
        assert_eq!(
            schedule_err("61 * * * *"),
            "61 is outside the minute field's 0–59."
        );
        assert_eq!(
            schedule_err("* * *"),
            "A cron schedule has five fields (minute hour day month weekday); this one has 3."
        );
        assert_eq!(
            schedule_err("@sometimes"),
            "@sometimes isn't a cron macro (use @hourly, @daily, @weekly, @monthly, @yearly or @reboot)."
        );
        assert_eq!(
            schedule_err("5-2 * * * *"),
            "The minute range 5-2 runs backwards."
        );
        assert_eq!(
            schedule_err("x * * * *"),
            "Can't read \"x\" in the minute field."
        );
        assert_eq!(
            schedule_err("*/0 * * * *"),
            "Can't read the step \"0\" in the minute field."
        );
        assert_eq!(
            schedule_err("1,,2 * * * *"),
            "The minute field has an empty item."
        );
        assert_eq!(
            schedule_err("-5 * * * *"),
            "-5 is outside the minute field's 0–59."
        );
    }

    #[test]
    fn reads_a_crontab() {
        let spec = parse_rb_cron(
            "# m h dom mon dow command\nSHELL=/bin/bash\nCRON_TZ=America/New_York\n\n0 3 * * * /usr/local/bin/backup --full\n@hourly /usr/bin/sync-mail\n61 * * * * broken".into(),
        )
        .unwrap();
        assert_eq!(spec.timezone.as_deref(), Some("America/New_York"));
        let schedules: Vec<_> = spec.entries.iter().map(|e| e.schedule.as_str()).collect();
        assert_eq!(schedules, ["0 3 * * *", "@hourly", "61 * * * *"]);
        assert_eq!(
            spec.entries[0].command.as_deref(),
            Some("/usr/local/bin/backup --full")
        );
        assert_eq!(spec.entries[1].parsed, Some(schedule("0 * * * *")));
        assert_eq!(spec.entries[2].parsed, None);
        assert_eq!(
            spec.entries[2].error.as_deref(),
            Some("61 is outside the minute field's 0–59.")
        );
        let quoted = parse_rb_cron("TZ=\"Europe/Paris\"\n0 3 * * *".into()).unwrap();
        assert_eq!(quoted.timezone.as_deref(), Some("Europe/Paris"));
    }

    #[test]
    fn json_entries_may_be_bare_strings() {
        let spec =
            parse_rb_cron(r#"{"timezone":"Mars/Olympus","entries":["0 3 * * *", 5]}"#.into())
                .unwrap();
        assert_eq!(spec.timezone.as_deref(), Some("Mars/Olympus"));
        assert_eq!(spec.entries.len(), 1);
        assert_eq!(spec.entries[0].schedule, "0 3 * * *");
        assert_eq!(spec.entries[0].label, None);
        assert_eq!(spec.entries[0].command, None);
    }

    #[test]
    fn errors() {
        let err = |s: &str| parse_rb_cron(s.into()).unwrap_err().to_string();
        assert_eq!(
            err(r#"{"entries":[{"label":"no schedule"}]}"#),
            "A cron block needs entries, each with a schedule."
        );
        assert_eq!(
            err("# only a comment\nPATH=/bin\n"),
            "A cron block needs at least one schedule line."
        );
    }
}
