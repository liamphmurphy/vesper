//! A cron schedule in plain English: "At 03:00 every day", "Every 15 minutes from 09:00 to
//! 17:59, Monday through Friday". Correct first; it falls back to listing values rather than
//! guess at a nicer phrase.

use super::cron::RbCronSchedule;
use super::text::list;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    All,
    Single(i64),
    Range(i64, i64),
    /// `start, start + step, … end`; `full_cycle` when it runs the whole field (`*/15`).
    Step {
        start: i64,
        step: i64,
        end: i64,
        full_cycle: bool,
    },
    List,
}

fn shape(values: &[i64], low: i64, high: i64) -> Shape {
    let (Some(&first), Some(&last)) = (values.first(), values.last()) else {
        return Shape::List;
    };
    let n = values.len() as i64;
    if n == high - low + 1 {
        return Shape::All;
    }
    if n == 1 {
        return Shape::Single(first);
    }
    if last - first == n - 1 {
        return Shape::Range(first, last);
    }
    let step = values[1] - values[0];
    if n >= 3 && step > 1 && values.windows(2).all(|w| w[1] - w[0] == step) {
        let full_cycle = first < low + step && last + step > high;
        return Shape::Step {
            start: first,
            step,
            end: last,
            full_cycle,
        };
    }
    Shape::List
}

fn time(h: i64, m: i64) -> String {
    format!("{h:02}:{m:02}")
}

fn ordinal(n: i64) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn weekday_name(d: i64) -> &'static str {
    [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ][d.rem_euclid(7) as usize]
}

fn month_name(m: i64) -> &'static str {
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ][(m - 1).rem_euclid(12) as usize]
}

fn and_list<I: IntoIterator<Item = String>>(items: I) -> String {
    list(&items.into_iter().collect::<Vec<_>>(), "and")
}

#[uniffi::export]
impl RbCronSchedule {
    /// The schedule in plain English.
    pub fn description(&self) -> String {
        if self.is_reboot {
            return "At startup".into();
        }
        let (time_phrase, is_fixed) = self.time_description();
        let mut text = time_phrase;
        let month_shape = shape(&self.months, 1, 12);
        // With both day fields written without `*`, either one matching is enough (Vixie's day
        // rule), so one that covers its whole range (`1-31`, `0-6`) means every day.
        let every_day = !self.dom_star
            && !self.dow_star
            && (self.days_of_month.len() == 31 || self.days_of_week.len() == 7);
        let dom_restricted = !every_day && self.days_of_month.len() < 31;
        let dow_restricted = !every_day && self.days_of_week.len() < 7;
        let mut month_done = false;
        if dom_restricted && dow_restricted {
            let link = if !self.dom_star && !self.dow_star {
                " or "
            } else {
                ", only "
            };
            text += &format!(" on {}{link}{}", self.dom_phrase(), self.dow_phrase(true));
        } else if dom_restricted {
            let months = if month_shape == Shape::All {
                "every month".to_string()
            } else {
                self.month_phrase(&month_shape)
            };
            text += &format!(" on {} of {months}", self.dom_phrase());
            month_done = true;
        } else if dow_restricted {
            match shape(&self.days_of_week, 0, 6) {
                Shape::Range(a, b) if b - a >= 2 => {
                    text += &format!(", {} through {}", weekday_name(a), weekday_name(b));
                }
                _ => text += &format!(" {}", self.dow_phrase(true)),
            }
        } else if is_fixed {
            text += " every day";
        }
        if !month_done && month_shape != Shape::All {
            if let Shape::Range(a, b) = month_shape {
                text += &format!(" from {} through {}", month_name(a), month_name(b));
            } else {
                text += &format!(" in {}", self.month_phrase(&month_shape));
            }
        }
        text
    }
}

impl RbCronSchedule {
    /// The time of day, and whether it names fixed times (so "every day" reads after it).
    fn time_description(&self) -> (String, bool) {
        let m = shape(&self.minutes, 0, 59);
        let h = shape(&self.hours, 0, 23);
        // A handful of times reads best listed, unless the minutes repeat all hour (`*/10`).
        let repeats_all_hour = matches!(
            m,
            Shape::Step {
                full_cycle: true,
                ..
            }
        );
        if m != Shape::All
            && h != Shape::All
            && !repeats_all_hour
            && self.minutes.len() * self.hours.len() <= 6
        {
            let times = self
                .hours
                .iter()
                .flat_map(|&hh| self.minutes.iter().map(move |&mm| time(hh, mm)));
            return (format!("At {}", and_list(times)), true);
        }
        match m {
            Shape::All => (format!("Every minute{}", self.hour_qualifier(&h)), false),
            Shape::Step {
                start,
                step,
                full_cycle: true,
                ..
            } => {
                let base = if start == 0 {
                    format!("Every {step} minutes")
                } else {
                    format!("Every {step} minutes from minute {start}")
                };
                (base + &self.hour_qualifier(&h), false)
            }
            Shape::Single(mm) => match h {
                Shape::All => (
                    if mm == 0 {
                        "Every hour".into()
                    } else {
                        format!("At {mm} minutes past every hour")
                    },
                    false,
                ),
                Shape::Range(a, b) => (
                    format!("Every hour from {} to {}", time(a, mm), time(b, mm)),
                    false,
                ),
                Shape::Step {
                    start,
                    step,
                    end,
                    full_cycle,
                } => {
                    if full_cycle {
                        let from = if start == 0 && mm == 0 {
                            String::new()
                        } else {
                            format!(", starting at {}", time(start, mm))
                        };
                        return (format!("Every {step} hours{from}"), false);
                    }
                    (
                        format!(
                            "Every {step} hours from {} to {}",
                            time(start, mm),
                            time(end, mm)
                        ),
                        false,
                    )
                }
                _ => (
                    format!("At {}", and_list(self.hours.iter().map(|&hh| time(hh, mm)))),
                    true,
                ),
            },
            _ => {
                let qualifier = if h == Shape::All {
                    " past every hour".to_string()
                } else {
                    self.hour_qualifier(&h)
                };
                (format!("At {}{qualifier}", self.minute_phrase(&m)), false)
            }
        }
    }

    fn minute_phrase(&self, shape: &Shape) -> String {
        match shape {
            Shape::Range(a, b) => format!("minutes {a} through {b}"),
            Shape::Step {
                start, step, end, ..
            } => format!("every {step} minutes from minute {start} through {end}"),
            _ => {
                let word = if self.minutes.len() == 1 {
                    "minute "
                } else {
                    "minutes "
                };
                word.to_string() + &and_list(self.minutes.iter().map(i64::to_string))
            }
        }
    }

    fn hour_qualifier(&self, shape: &Shape) -> String {
        match shape {
            Shape::All => String::new(),
            Shape::Single(h) => format!(" from {} to {}", time(*h, 0), time(*h, 59)),
            Shape::Range(a, b) => format!(" from {} to {}", time(*a, 0), time(*b, 59)),
            Shape::Step {
                start: 0,
                step,
                full_cycle: true,
                ..
            } => format!(" during every {} hour", ordinal(*step)),
            _ => format!(
                " during the {} hours",
                and_list(self.hours.iter().map(|&h| time(h, 0)))
            ),
        }
    }

    fn dom_phrase(&self) -> String {
        match shape(&self.days_of_month, 1, 31) {
            Shape::Single(d) => format!("day {d}"),
            Shape::Range(a, b) => format!("days {a} through {b}"),
            Shape::Step {
                start, step, end, ..
            } => format!("every {} day from day {start} through {end}", ordinal(step)),
            _ => format!(
                "days {}",
                and_list(self.days_of_month.iter().map(i64::to_string))
            ),
        }
    }

    fn dow_phrase(&self, leading_on: bool) -> String {
        if let Shape::Range(a, b) = shape(&self.days_of_week, 0, 6)
            && b - a >= 2
        {
            return format!("{} through {}", weekday_name(a), weekday_name(b));
        }
        let names = and_list(
            self.days_of_week
                .iter()
                .map(|&d| weekday_name(d).to_string()),
        );
        if leading_on {
            format!("on {names}")
        } else {
            names
        }
    }

    fn month_phrase(&self, shape: &Shape) -> String {
        if let Shape::Range(a, b) = shape {
            return format!("{} through {}", month_name(*a), month_name(*b));
        }
        and_list(self.months.iter().map(|&m| month_name(m).to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::cron::parse_rb_cron_schedule;

    fn describe(schedule: &str) -> String {
        parse_rb_cron_schedule(schedule.into())
            .unwrap()
            .description()
    }

    #[test]
    fn describes_common_schedules_in_plain_english() {
        assert_eq!(describe("0 3 * * *"), "At 03:00 every day");
        assert_eq!(
            describe("*/15 9-17 * * 1-5"),
            "Every 15 minutes from 09:00 to 17:59, Monday through Friday"
        );
        assert_eq!(describe("* * * * *"), "Every minute");
        assert_eq!(describe("0 * * * *"), "Every hour");
        assert_eq!(describe("30 * * * *"), "At 30 minutes past every hour");
        assert_eq!(describe("0 */3 * * *"), "Every 3 hours");
        assert_eq!(
            describe("0 */6 * * *"),
            "At 00:00, 06:00, 12:00 and 18:00 every day"
        );
        assert_eq!(describe("@reboot"), "At startup");
        assert_eq!(describe("0 12 1 * *"), "At 12:00 on day 1 of every month");
        assert_eq!(describe("0 0 1 1 *"), "At 00:00 on day 1 of January");
        assert_eq!(
            describe("0 9 * 6-8 0,6"),
            "At 09:00 on Sunday and Saturday from June through August"
        );
        assert_eq!(describe("0 9 13 * 5"), "At 09:00 on day 13 or on Friday");
        assert_eq!(
            describe("5,10 8,12,18 * * *"),
            "At 08:05, 08:10, 12:05, 12:10, 18:05 and 18:10 every day"
        );
        assert_eq!(
            describe("0 2 */2 * *"),
            "At 02:00 on every 2nd day from day 1 through 31 of every month"
        );
    }
}
