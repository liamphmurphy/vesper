//! `gantt` diagram parser, proleptic Gregorian UTC calendar math, exclusions, ticks, and SVG renderer.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::scan::{EmMermaidSource, keyword, statements};
use super::svg::{
    SMALL_SIZE, SvgBuilder, collapse, label_lines, line_height, text_width, wrap_lines,
};
use super::{
    EmMermaidDrawing, EmMermaidError, EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme,
    MAX_ROWS,
};

pub const GANTT_MINUTE: i64 = 60_000;
pub const GANTT_HOUR: i64 = 3_600_000;
pub const GANTT_DAY: i64 = 86_400_000;

const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_LONG: [&str; 12] = [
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
];
const WEEKDAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const WEEKDAYS_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

static DURATION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]+(?:\.[0-9]+)?)\s*(ms|s|m|h|d|w|M|y)$").unwrap());
static TICK_INTERVAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([1-9][0-9]{0,5})\s*(millisecond|second|minute|hour|day|week|month)$").unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmGanttTask {
    pub name: String,
    pub section: i64,
    pub done: bool,
    pub active: bool,
    pub crit: bool,
    pub milestone: bool,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EmGanttStep {
    Fixed { ms: i64 },
    Weeks { count: i64 },
    Months { count: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmGanttChart {
    pub title: Option<String>,
    pub sections: Vec<String>,
    pub tasks: Vec<EmGanttTask>,
    pub axis_format: Option<String>,
    pub tick_interval: Option<EmGanttStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmGanttTicks {
    pub times: Vec<i64>,
    pub format: String,
}

impl EmGanttStep {
    pub fn parse_tick_interval(s: &str) -> Option<Self> {
        let caps = TICK_INTERVAL_RE.captures(s)?;
        let n: i64 = caps.get(1)?.as_str().parse().ok()?;
        match caps.get(2)?.as_str() {
            "millisecond" => Some(Self::Fixed { ms: n }),
            "second" => Some(Self::Fixed { ms: n * 1000 }),
            "minute" => Some(Self::Fixed {
                ms: n * GANTT_MINUTE,
            }),
            "hour" => Some(Self::Fixed { ms: n * GANTT_HOUR }),
            "day" => Some(Self::Fixed { ms: n * GANTT_DAY }),
            "week" => Some(Self::Weeks { count: n }),
            _ => Some(Self::Months { count: n }),
        }
    }

    pub fn approximate(&self) -> f64 {
        match *self {
            Self::Fixed { ms } => ms as f64,
            Self::Weeks { count } => (count * 7 * GANTT_DAY) as f64,
            Self::Months { count } => count as f64 * 30.436875 * GANTT_DAY as f64,
        }
    }

    pub fn is_sub_day(&self) -> bool {
        matches!(*self, Self::Fixed { ms } if ms < GANTT_DAY)
    }

    pub fn times(&self, lo: i64, hi: i64) -> Vec<i64> {
        let mut out = Vec::new();
        match *self {
            Self::Fixed { ms } => {
                let mut t = Self::ceil_div_mul(lo, ms);
                while t <= hi {
                    out.push(t);
                    t += ms;
                }
            }
            Self::Weeks { count } => {
                let period = count * 7 * GANTT_DAY;
                let mut t = Self::ceil_div_mul(lo - 3 * GANTT_DAY, period) + 3 * GANTT_DAY;
                while t <= hi {
                    out.push(t);
                    t += period;
                }
            }
            Self::Months { count } => {
                let (year, month, _) = civil(day_number(lo));
                let mut index = year * 12 + (month - 1) as i64;
                index = (index + count - 1) / count * count;
                loop {
                    let y = if index >= 0 {
                        index / 12
                    } else {
                        (index - 11) / 12
                    };
                    let t = days(y, (index - y * 12) as i32 + 1, 1) * GANTT_DAY;
                    if t > hi {
                        break;
                    }
                    if t >= lo {
                        out.push(t);
                    }
                    index += count;
                }
            }
        }
        out
    }

    fn ceil_div_mul(v: i64, step: i64) -> i64 {
        let q = if v >= 0 {
            (v + step - 1) / step
        } else {
            v / step
        };
        q * step
    }
}

pub fn days(y: i64, m: i32, d: i32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = ((153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1) as i64;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil(z: i64) -> (i64, i32, i32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as i32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as i32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

pub fn days_in(y: i64, m: i32) -> i32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days(ny, nm, 1) - days(y, m, 1)) as i32
}

pub fn day_number(ms: i64) -> i64 {
    if ms >= 0 {
        ms / GANTT_DAY
    } else {
        (ms - GANTT_DAY + 1) / GANTT_DAY
    }
}

pub fn weekday(dn: i64) -> i32 {
    (((dn + 4) % 7 + 7) % 7) as i32
}

pub fn add_months(ms: i64, n: i64) -> i64 {
    let dn = day_number(ms);
    let time_of_day = ms - dn * GANTT_DAY;
    let (year, month, day) = civil(dn);
    let total = year * 12 + (month - 1) as i64 + n;
    let y = if total >= 0 {
        total / 12
    } else {
        (total - 11) / 12
    };
    let m = (total - y * 12) as i32 + 1;
    days(y, m, day.min(days_in(y, m))) * GANTT_DAY + time_of_day
}

#[derive(Debug, Clone, Copy)]
struct GanttDuration {
    amount: f64,
    unit: &'static str,
}

impl GanttDuration {
    fn parse(s: &str) -> Option<Self> {
        let caps = DURATION_RE.captures(s)?;
        let amount: f64 = caps.get(1)?.as_str().parse().ok()?;
        let unit = match caps.get(2)?.as_str() {
            "ms" => "ms",
            "s" => "s",
            "m" => "m",
            "h" => "h",
            "d" => "d",
            "w" => "w",
            "M" => "M",
            "y" => "y",
            _ => return None,
        };
        Some(Self { amount, unit })
    }

    fn added(self, ms: i64) -> i64 {
        let fixed = match self.unit {
            "ms" => 1.0,
            "s" => 1000.0,
            "m" => GANTT_MINUTE as f64,
            "h" => GANTT_HOUR as f64,
            "d" => GANTT_DAY as f64,
            "w" => (GANTT_DAY * 7) as f64,
            "M" | "y" => {
                let months = if self.unit == "M" {
                    self.amount
                } else {
                    self.amount * 12.0
                };
                if months == months.round() && months.abs() < 1e6 {
                    return add_months(ms, months as i64);
                }
                GANTT_DAY as f64 * 30.436875 * if self.unit == "M" { 1.0 } else { 12.0 }
            }
            _ => 1.0,
        };
        let delta = (self.amount * fixed).round();
        if delta < 1e15 {
            ms + delta as i64
        } else {
            ms + 1_000_000_000_000_000
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DateToken {
    Literal(String),
    Year4,
    Year2,
    Month2,
    Month1,
    MonthShort,
    MonthLong,
    Day2,
    Day1,
    Hour2,
    Hour1,
    Hour12Two,
    Hour12One,
    Minute2,
    Minute1,
    Second2,
    Second1,
    Millis,
    Meridiem,
    UnixSeconds,
    UnixMillis,
}

pub struct GanttDateFormat {
    pub pattern: String,
    tokens: Vec<DateToken>,
}

impl GanttDateFormat {
    const TABLE: [(&'static str, DateToken); 21] = [
        ("YYYY", DateToken::Year4),
        ("YY", DateToken::Year2),
        ("MMMM", DateToken::MonthLong),
        ("MMM", DateToken::MonthShort),
        ("MM", DateToken::Month2),
        ("M", DateToken::Month1),
        ("DD", DateToken::Day2),
        ("D", DateToken::Day1),
        ("HH", DateToken::Hour2),
        ("H", DateToken::Hour1),
        ("hh", DateToken::Hour12Two),
        ("h", DateToken::Hour12One),
        ("mm", DateToken::Minute2),
        ("m", DateToken::Minute1),
        ("ss", DateToken::Second2),
        ("s", DateToken::Second1),
        ("SSS", DateToken::Millis),
        ("A", DateToken::Meridiem),
        ("a", DateToken::Meridiem),
        ("X", DateToken::UnixSeconds),
        ("x", DateToken::UnixMillis),
    ];

    pub fn new(pattern: &str) -> Self {
        let mut tokens = Vec::new();
        let bytes = pattern.as_bytes();
        let mut i = 0usize;
        'outer: while i < bytes.len() {
            if bytes[i] == b'['
                && let Some(close) = pattern[i..].find(']')
            {
                tokens.push(DateToken::Literal(pattern[i + 1..i + close].to_string()));
                i += close + 1;
                continue;
            }
            for (spelling, tok) in &Self::TABLE {
                if pattern[i..].starts_with(spelling) {
                    tokens.push(tok.clone());
                    i += spelling.len();
                    continue 'outer;
                }
            }
            let ch = pattern[i..].chars().next().unwrap();
            tokens.push(DateToken::Literal(ch.to_string()));
            i += ch.len_utf8();
        }
        Self {
            pattern: pattern.to_string(),
            tokens,
        }
    }

    pub fn iso(s: &str) -> Option<i64> {
        static ISO_FORMATS: LazyLock<Vec<GanttDateFormat>> = LazyLock::new(|| {
            [
                "YYYY-MM-DD",
                "YYYY-MM-DD[T]HH:mm",
                "YYYY-MM-DD[T]HH:mm:ss",
                "YYYY-MM-DD HH:mm",
                "YYYY-MM-DD HH:mm:ss",
            ]
            .into_iter()
            .map(GanttDateFormat::new)
            .collect()
        });
        for f in ISO_FORMATS.iter() {
            if let Some(ms) = f.parse(s) {
                return Some(ms);
            }
        }
        None
    }

    pub fn parse(&self, input: &str) -> Option<i64> {
        let s: Vec<char> = input.trim().chars().collect();
        let mut i = 0usize;
        let mut year = 1970i64;
        let mut month = 1i32;
        let mut day = 1i32;
        let mut hour = 0i32;
        let mut minute = 0i32;
        let mut second = 0i32;
        let mut millis = 0i32;
        let mut pm: Option<bool> = None;
        let mut absolute: Option<i64> = None;

        let digits = |s: &[char], i: &mut usize, min: usize, max: usize| -> Option<i64> {
            let mut n = 0usize;
            let mut v = 0i64;
            while n < max && *i < s.len() && s[*i].is_ascii_digit() {
                v = v * 10 + (s[*i] as u8 - b'0') as i64;
                *i += 1;
                n += 1;
            }
            if n >= min { Some(v) } else { None }
        };
        let word = |s: &[char], i: &mut usize, names: &[&str]| -> Option<usize> {
            for (k, &name) in names.iter().enumerate() {
                let a: Vec<char> = name.chars().collect();
                if *i + a.len() <= s.len() {
                    let slice: String = s[*i..*i + a.len()].iter().collect();
                    if slice.eq_ignore_ascii_case(name) {
                        *i += a.len();
                        return Some(k);
                    }
                }
            }
            None
        };

        for tok in &self.tokens {
            match tok {
                DateToken::Literal(l) => {
                    let a: Vec<char> = l.chars().collect();
                    if i + a.len() > s.len() || s[i..i + a.len()] != a[..] {
                        return None;
                    }
                    i += a.len();
                }
                DateToken::Year4 => year = digits(&s, &mut i, 4, 4)?,
                DateToken::Year2 => {
                    let v = digits(&s, &mut i, 2, 2)?;
                    year = v + if v > 68 { 1900 } else { 2000 };
                }
                DateToken::Month2 => month = digits(&s, &mut i, 2, 2)? as i32,
                DateToken::Month1 => month = digits(&s, &mut i, 1, 2)? as i32,
                DateToken::MonthShort => month = word(&s, &mut i, &MONTHS_SHORT)? as i32 + 1,
                DateToken::MonthLong => month = word(&s, &mut i, &MONTHS_LONG)? as i32 + 1,
                DateToken::Day2 => day = digits(&s, &mut i, 2, 2)? as i32,
                DateToken::Day1 => day = digits(&s, &mut i, 1, 2)? as i32,
                DateToken::Hour2 | DateToken::Hour12Two => hour = digits(&s, &mut i, 2, 2)? as i32,
                DateToken::Hour1 | DateToken::Hour12One => hour = digits(&s, &mut i, 1, 2)? as i32,
                DateToken::Minute2 => minute = digits(&s, &mut i, 2, 2)? as i32,
                DateToken::Minute1 => minute = digits(&s, &mut i, 1, 2)? as i32,
                DateToken::Second2 => second = digits(&s, &mut i, 2, 2)? as i32,
                DateToken::Second1 => second = digits(&s, &mut i, 1, 2)? as i32,
                DateToken::Millis => millis = digits(&s, &mut i, 3, 3)? as i32,
                DateToken::Meridiem => pm = Some(word(&s, &mut i, &["am", "pm"])? == 1),
                DateToken::UnixSeconds => absolute = Some(digits(&s, &mut i, 1, 12)? * 1000),
                DateToken::UnixMillis => absolute = Some(digits(&s, &mut i, 1, 15)?),
            }
        }
        if i != s.len() {
            return None;
        }
        if let Some(abs) = absolute {
            return Some(abs);
        }
        if let Some(is_pm) = pm {
            if !(1..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + if is_pm { 12 } else { 0 };
        }
        if !(1..=12).contains(&month)
            || !(1..=days_in(year, month)).contains(&day)
            || hour >= 24
            || minute >= 60
            || second >= 60
        {
            return None;
        }
        Some(
            days(year, month, day) * GANTT_DAY
                + hour as i64 * GANTT_HOUR
                + minute as i64 * GANTT_MINUTE
                + second as i64 * 1000
                + millis as i64,
        )
    }
}

pub fn format_time(ms: i64, f: &str) -> String {
    let dn = day_number(ms);
    let time_of_day = ms - dn * GANTT_DAY;
    let (year, month, day) = civil(dn);
    let h = (time_of_day / GANTT_HOUR) as i32;
    let mi = (time_of_day % GANTT_HOUR / GANTT_MINUTE) as i32;
    let s = (time_of_day % GANTT_MINUTE / 1000) as i32;
    let l = (time_of_day % 1000) as i32;

    let mut out = String::new();
    let mut it = f.chars();
    while let Some(ch) = it.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(mut d) = it.next() else {
            out.push('%');
            break;
        };
        let mut pad = true;
        if matches!(d, '-' | '_' | '0') {
            pad = d == '0';
            let Some(next) = it.next() else {
                out.push('%');
                out.push(d);
                break;
            };
            d = next;
        }
        let p = |v: i32, w: usize| -> String {
            let s = v.to_string();
            if pad && s.len() < w {
                format!("{}{s}", "0".repeat(w - s.len()))
            } else {
                s
            }
        };
        match d {
            'Y' => out.push_str(&year.to_string()),
            'y' => out.push_str(&p((((year % 100) + 100) % 100) as i32, 2)),
            'm' => out.push_str(&p(month, 2)),
            'd' => out.push_str(&p(day, 2)),
            'e' => out.push_str(&day.to_string()),
            'b' => out.push_str(MONTHS_SHORT[(month - 1) as usize]),
            'B' => out.push_str(MONTHS_LONG[(month - 1) as usize]),
            'a' => out.push_str(WEEKDAYS_SHORT[weekday(dn) as usize]),
            'A' => out.push_str(WEEKDAYS_LONG[weekday(dn) as usize]),
            'H' => out.push_str(&p(h, 2)),
            'I' => out.push_str(&p(if h % 12 == 0 { 12 } else { h % 12 }, 2)),
            'M' => out.push_str(&p(mi, 2)),
            'S' => out.push_str(&p(s, 2)),
            'L' => out.push_str(&p(l, 3)),
            'p' => out.push_str(if h < 12 { "AM" } else { "PM" }),
            'j' => out.push_str(&p((dn - days(year, 1, 1)) as i32 + 1, 3)),
            '%' => out.push('%'),
            other => {
                out.push('%');
                out.push(other);
            }
        }
    }
    out
}

fn candidate_steps() -> Vec<EmGanttStep> {
    let mut c = Vec::new();
    for s in [1, 5, 15, 30] {
        c.push(EmGanttStep::Fixed { ms: s * 1000 });
    }
    for m in [1, 5, 15, 30] {
        c.push(EmGanttStep::Fixed {
            ms: m * GANTT_MINUTE,
        });
    }
    for h in [1, 3, 6, 12] {
        c.push(EmGanttStep::Fixed { ms: h * GANTT_HOUR });
    }
    for d in [1, 2] {
        c.push(EmGanttStep::Fixed { ms: d * GANTT_DAY });
    }
    for w in [1, 2] {
        c.push(EmGanttStep::Weeks { count: w });
    }
    for mo in [1, 3, 6] {
        c.push(EmGanttStep::Months { count: mo });
    }
    let mut years = 1i64;
    while years <= 100_000 {
        for k in [1, 2, 5] {
            c.push(EmGanttStep::Months {
                count: 12 * years * k,
            });
        }
        years *= 10;
    }
    c
}

pub fn compute_ticks(
    lo: i64,
    hi: i64,
    width: f64,
    fixed: Option<&EmGanttStep>,
    format: Option<&str>,
) -> EmGanttTicks {
    let span = (hi - lo) as f64;
    let format_for = |step: &EmGanttStep| -> String {
        format.map(ToOwned::to_owned).unwrap_or_else(|| {
            if step.is_sub_day() {
                "%H:%M"
            } else {
                "%Y-%m-%d"
            }
            .to_string()
        })
    };
    if let Some(step) = fixed
        && span / step.approximate() <= 200.0
    {
        return EmGanttTicks {
            times: step.times(lo, hi),
            format: format_for(step),
        };
    }
    let candidates = candidate_steps();
    for step in &candidates {
        if span / step.approximate() > 24.0 {
            continue;
        }
        let times = step.times(lo, hi);
        let f = format_for(step);
        let widest = times
            .iter()
            .map(|&t| text_width(&format_time(t, &f), SMALL_SIZE, false, false))
            .fold(0.0, f64::max);
        let spacing = step.approximate() / span * width;
        if spacing >= widest + 16.0 {
            return EmGanttTicks { times, format: f };
        }
    }
    let last = candidates.last().unwrap();
    EmGanttTicks {
        times: last.times(lo, hi),
        format: format_for(last),
    }
}

struct GanttExclusions {
    weekdays: HashSet<i32>,
    days: HashSet<i64>,
    included: HashSet<i64>,
}

impl GanttExclusions {
    const WEEKDAY_NAMES: [&'static str; 7] = [
        "sunday",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
    ];

    fn parse(
        excludes: &[(String, i64)],
        includes: &[(String, i64)],
        format: &GanttDateFormat,
    ) -> Result<Self, EmMermaidError> {
        let mut ex = Self {
            weekdays: HashSet::new(),
            days: HashSet::new(),
            included: HashSet::new(),
        };
        for (word, line) in excludes {
            let w = word.to_ascii_lowercase();
            if w == "weekends" {
                ex.weekdays.insert(0);
                ex.weekdays.insert(6);
                continue;
            }
            if let Some(d) = Self::WEEKDAY_NAMES.iter().position(|&n| n == w) {
                ex.weekdays.insert(d as i32);
                continue;
            }
            let ms = format
                .parse(word)
                .or_else(|| GanttDateFormat::iso(word))
                .ok_or_else(|| EmMermaidError::Syntax {
                    line: *line,
                    message: format!(
                        "\"{word}\" isn't weekends, a weekday or a date in {}",
                        format.pattern
                    ),
                })?;
            ex.days.insert(day_number(ms));
        }
        for (word, line) in includes {
            let ms = format
                .parse(word)
                .or_else(|| GanttDateFormat::iso(word))
                .ok_or_else(|| EmMermaidError::Syntax {
                    line: *line,
                    message: format!("\"{word}\" isn't a date in {}", format.pattern),
                })?;
            ex.included.insert(day_number(ms));
        }
        Ok(ex)
    }

    fn is_empty(&self) -> bool {
        self.weekdays.is_empty() && self.days.is_empty()
    }

    fn excludes(&self, ms: i64) -> bool {
        let d = day_number(ms);
        if self.included.contains(&d) {
            return false;
        }
        self.days.contains(&d) || self.weekdays.contains(&weekday(d))
    }

    fn extend(&self, start: i64, mut end: i64) -> Result<i64, EmMermaidError> {
        if self.is_empty() {
            return Ok(end);
        }
        let mut day = start;
        let mut steps = 0usize;
        while day <= end {
            if self.excludes(day) {
                end += GANTT_DAY;
            }
            day += GANTT_DAY;
            steps += 1;
            if steps > 100_000 {
                return Err(EmMermaidError::TooLarge);
            }
        }
        Ok(end)
    }
}

enum StartSpec {
    Date(i64),
    After(Vec<String>),
    Previous,
}

enum EndSpec {
    Date(i64),
    Duration(GanttDuration),
    Until(Vec<String>),
}

struct RawTask {
    task: EmGanttTask,
    id: Option<String>,
    start: StartSpec,
    end: EndSpec,
    line: i64,
}

impl EmGanttChart {
    const CHART_WIDTH: f64 = 800.0;
    const ROW_HEIGHT: f64 = 28.0;
    const BAR_HEIGHT: f64 = 20.0;
    const SECTION_SIZE: f64 = 13.0;
    const MIN_LABEL_COLUMN: f64 = 80.0;
    const MAX_LABEL_COLUMN: f64 = 200.0;

    pub fn parse(doc: &EmMermaidSource) -> Result<Self, EmMermaidError> {
        let mut g = Self {
            title: doc.title.clone(),
            sections: vec![String::new()],
            tasks: Vec::new(),
            axis_format: None,
            tick_interval: None,
        };
        let mut format = GanttDateFormat::new("YYYY-MM-DD");
        let mut excludes: Vec<(String, i64)> = Vec::new();
        let mut includes: Vec<(String, i64)> = Vec::new();
        let mut inclusive_end = false;
        let mut raw: Vec<RawTask> = Vec::new();
        let mut skipping_block = false;

        for stmt in statements(&doc.lines, &doc.header_rest, doc.header_line) {
            let t = stmt.text.as_str();
            if skipping_block {
                if t.contains('}') {
                    skipping_block = false;
                }
                continue;
            }
            if t.starts_with("accTitle") || t.starts_with("accDescr") {
                if t.contains('{') && !t.contains('}') {
                    skipping_block = true;
                }
                continue;
            }
            if let Some(rest) = keyword(t, "title") {
                if !rest.is_empty() {
                    g.title = Some(rest);
                }
                continue;
            }
            if let Some(rest) = keyword(t, "dateFormat") {
                if !rest.is_empty() {
                    format = GanttDateFormat::new(&rest);
                }
                continue;
            }
            if let Some(rest) = keyword(t, "axisFormat") {
                g.axis_format = if rest.is_empty() { None } else { Some(rest) };
                continue;
            }
            if let Some(rest) = keyword(t, "tickInterval") {
                let step = EmGanttStep::parse_tick_interval(&rest).ok_or_else(|| {
                    EmMermaidError::Syntax {
                        line: stmt.number,
                        message: "tickInterval is a number and a unit, like 1week".into(),
                    }
                })?;
                g.tick_interval = Some(step);
                continue;
            }
            if let Some(rest) = keyword(t, "excludes") {
                excludes.extend(Self::day_list(&rest, stmt.number));
                continue;
            }
            if let Some(rest) = keyword(t, "includes") {
                includes.extend(Self::day_list(&rest, stmt.number));
                continue;
            }
            if keyword(t, "inclusiveEndDates").is_some() {
                inclusive_end = true;
                continue;
            }
            if [
                "todayMarker",
                "topAxis",
                "weekday",
                "weekend",
                "displayMode",
                "click",
            ]
            .iter()
            .any(|kw| keyword(t, kw).is_some())
            {
                continue;
            }
            if let Some(rest) = keyword(t, "section")
                && !rest.contains(':')
            {
                g.sections.push(rest);
                continue;
            }
            let task = Self::parse_task(
                t,
                stmt.number,
                (g.sections.len() - 1) as i64,
                &format,
                inclusive_end,
            )?;
            raw.push(task);
            if raw.len() > MAX_ROWS {
                return Err(EmMermaidError::TooLarge);
            }
        }

        if raw.is_empty() {
            return Err(EmMermaidError::Syntax {
                line: doc.header_line,
                message: "the gantt chart has no tasks".into(),
            });
        }
        let calendar = GanttExclusions::parse(&excludes, &includes, &format)?;
        g.tasks = Self::resolve(&raw, &calendar)?;
        Ok(g)
    }

    fn day_list(s: &str, line: i64) -> Vec<(String, i64)> {
        s.split([',', ' ', '\t'])
            .filter(|p| !p.is_empty())
            .map(|p| (p.to_string(), line))
            .collect()
    }

    fn parse_task(
        t: &str,
        line: i64,
        section: i64,
        format: &GanttDateFormat,
        inclusive_end: bool,
    ) -> Result<RawTask, EmMermaidError> {
        let Some(colon) = t.find(':') else {
            return Err(EmMermaidError::Syntax {
                line,
                message: "expected a task like Design : 2024-01-01, 3d".into(),
            });
        };
        let name = collapse(&t[..colon]);
        if name.is_empty() {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a task needs a name before the colon".into(),
            });
        }
        let mut fields: Vec<String> = t[colon + 1..]
            .split(',')
            .map(|s| s.trim().to_string())
            .collect();
        let mut task = EmGanttTask {
            name,
            section,
            done: false,
            active: false,
            crit: false,
            milestone: false,
            start: 0,
            end: 0,
        };
        while fields.len() > 1 {
            match fields[0].to_ascii_lowercase().as_str() {
                "done" => task.done = true,
                "active" => task.active = true,
                "crit" => task.crit = true,
                "milestone" => task.milestone = true,
                _ => break,
            }
            fields.remove(0);
        }
        if !(1..=3).contains(&fields.len()) || fields.iter().any(String::is_empty) {
            return Err(EmMermaidError::Syntax {
                line,
                message: "a task's data is [tags,] [id,] [start,] end, like a1, 2024-01-01, 3d"
                    .into(),
            });
        }
        let id = if fields.len() == 3 {
            Some(fields.remove(0))
        } else {
            None
        };
        let start = if fields.len() == 2 {
            let s = fields.remove(0);
            if let Some(ids) = keyword(&s, "after") {
                let list: Vec<String> = ids.split_whitespace().map(ToOwned::to_owned).collect();
                if list.is_empty() {
                    return Err(EmMermaidError::Syntax {
                        line,
                        message: "after needs a task id".into(),
                    });
                }
                StartSpec::After(list)
            } else if let Some(ms) = format.parse(&s).or_else(|| GanttDateFormat::iso(&s)) {
                StartSpec::Date(ms)
            } else {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: format!("\"{s}\" isn't a date in {} or after <id>", format.pattern),
                });
            }
        } else {
            StartSpec::Previous
        };
        let e = &fields[0];
        let end = if let Some(ids) = keyword(e, "until") {
            let list: Vec<String> = ids.split_whitespace().map(ToOwned::to_owned).collect();
            if list.is_empty() {
                return Err(EmMermaidError::Syntax {
                    line,
                    message: "until needs a task id".into(),
                });
            }
            EndSpec::Until(list)
        } else if let Some(ms) = format.parse(e).or_else(|| GanttDateFormat::iso(e)) {
            EndSpec::Date(if inclusive_end { ms + GANTT_DAY } else { ms })
        } else if let Some(d) = GanttDuration::parse(e) {
            EndSpec::Duration(d)
        } else {
            return Err(EmMermaidError::Syntax {
                line,
                message: format!(
                    "\"{e}\" isn't a date in {} or a duration like 3d",
                    format.pattern
                ),
            });
        };
        Ok(RawTask {
            task,
            id,
            start,
            end,
            line,
        })
    }

    fn resolve(
        raw: &[RawTask],
        calendar: &GanttExclusions,
    ) -> Result<Vec<EmGanttTask>, EmMermaidError> {
        let mut by_id: HashMap<&str, usize> = HashMap::new();
        for (i, r) in raw.iter().enumerate() {
            if let Some(id) = r.id.as_deref() {
                by_id.entry(id).or_insert(i);
            }
        }
        #[derive(Clone, Copy)]
        enum State {
            Pending,
            Resolving,
            Done(i64, i64),
        }
        let mut states = vec![State::Pending; raw.len()];

        fn times(
            i: usize,
            raw: &[RawTask],
            by_id: &HashMap<&str, usize>,
            calendar: &GanttExclusions,
            states: &mut [State],
        ) -> Result<(i64, i64), EmMermaidError> {
            match states[i] {
                State::Done(s, e) => return Ok((s, e)),
                State::Resolving => {
                    return Err(EmMermaidError::Syntax {
                        line: raw[i].line,
                        message: "task dependencies form a cycle".into(),
                    });
                }
                State::Pending => {}
            }
            states[i] = State::Resolving;
            let r = &raw[i];
            let lookup = |id: &str| -> Result<usize, EmMermaidError> {
                by_id
                    .get(id)
                    .copied()
                    .ok_or_else(|| EmMermaidError::Syntax {
                        line: r.line,
                        message: format!("no task has the id \"{id}\""),
                    })
            };
            let start = match &r.start {
                StartSpec::Date(ms) => *ms,
                StartSpec::After(ids) => {
                    let mut latest = i64::MIN;
                    for id in ids {
                        let j = lookup(id)?;
                        latest = latest.max(times(j, raw, by_id, calendar, states)?.1);
                    }
                    latest
                }
                StartSpec::Previous => {
                    if i == 0 {
                        return Err(EmMermaidError::Syntax {
                            line: r.line,
                            message: "the first task needs a start date".into(),
                        });
                    }
                    times(i - 1, raw, by_id, calendar, states)?.1
                }
            };
            let mut end = match &r.end {
                EndSpec::Date(ms) => *ms,
                EndSpec::Duration(d) => calendar.extend(start, d.added(start))?,
                EndSpec::Until(ids) => {
                    let mut earliest = i64::MAX;
                    for id in ids {
                        let j = lookup(id)?;
                        earliest = earliest.min(times(j, raw, by_id, calendar, states)?.0);
                    }
                    earliest
                }
            };
            end = end.max(start);
            states[i] = State::Done(start, end);
            Ok((start, end))
        }

        let mut out = Vec::with_capacity(raw.len());
        for i in 0..raw.len() {
            let mut t = raw[i].task.clone();
            let (s, e) = times(i, raw, &by_id, calendar, &mut states)?;
            t.start = s;
            t.end = e;
            out.push(t);
        }
        Ok(out)
    }

    pub fn draw(&self, theme: &EmMermaidTheme) -> EmMermaidDrawing {
        let small = SMALL_SIZE;
        let lh_section = line_height(Self::SECTION_SIZE);
        let section_lines: Vec<Vec<String>> = self
            .sections
            .iter()
            .map(|s| {
                label_lines(s)
                    .into_iter()
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .collect();
        let widest = section_lines
            .iter()
            .flatten()
            .map(|l| text_width(l, Self::SECTION_SIZE, true, false))
            .fold(0.0, f64::max);
        let label_column = (widest + 20.0).clamp(Self::MIN_LABEL_COLUMN, Self::MAX_LABEL_COLUMN);
        let wrapped: Vec<Vec<String>> = section_lines
            .iter()
            .map(|ls| wrap_lines(ls, label_column - 16.0, Self::SECTION_SIZE, true))
            .collect();

        let mut lo = self.tasks.iter().map(|t| t.start).min().unwrap_or(0);
        let mut hi = self.tasks.iter().map(|t| t.end).max().unwrap_or(0);
        if hi - lo < GANTT_MINUTE {
            lo -= GANTT_DAY / 2;
            hi += GANTT_DAY / 2;
        }
        let span = (hi - lo) as f64;
        let left = label_column;
        let x_of = |t: i64| left + (t - lo) as f64 / span * Self::CHART_WIDTH;

        let mut bands: Vec<(f64, f64, usize)> = Vec::new();
        let mut row_top = vec![0.0; self.tasks.len()];
        let mut y = 0.0;
        for (s, wrapped_lines) in wrapped.iter().enumerate() {
            let members: Vec<usize> = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.section == s as i64)
                .map(|(i, _)| i)
                .collect();
            if members.is_empty() && self.sections[s].is_empty() {
                continue;
            }
            for (k, &idx) in members.iter().enumerate() {
                row_top[idx] = y + k as f64 * Self::ROW_HEIGHT;
            }
            let h = (members.len() as f64 * Self::ROW_HEIGHT)
                .max(lh_section * wrapped_lines.len() as f64 + 8.0);
            bands.push((y, h, s));
            y += h;
        }
        let rows_bottom = y;

        let ticks = compute_ticks(
            lo,
            hi,
            Self::CHART_WIDTH,
            self.tick_interval.as_ref(),
            self.axis_format.as_deref(),
        );
        let tick_labels: Vec<String> = ticks
            .times
            .iter()
            .map(|&t| format_time(t, &ticks.format))
            .collect();
        let tick_overhang = tick_labels
            .last()
            .map(|l| text_width(l, small, false, false) / 2.0)
            .unwrap_or(0.0);

        enum DrawOp {
            Milestone {
                cx: f64,
                mid: f64,
                r: f64,
                fill: String,
                stroke: Option<String>,
                name: String,
                label_x: f64,
            },
            Bar {
                bar: EmMermaidRect,
                fill: String,
                fill_opacity: Option<f64>,
                stroke: Option<String>,
                name: String,
                label_x: f64,
                mid: f64,
                anchor: &'static str,
                color: String,
            },
        }

        let mut ops = Vec::new();
        let mut frames = Vec::new();
        let mut right = left + Self::CHART_WIDTH + tick_overhang;

        for (i, t) in self.tasks.iter().enumerate() {
            let (fill, fill_opacity, stroke) = Self::paint(t, theme);
            let text_color = if fill_opacity.is_none() {
                theme.ink_on(&fill)
            } else {
                theme.text.clone()
            };
            let mid = row_top[i] + Self::ROW_HEIGHT / 2.0;
            let label_width = text_width(&t.name, small, false, false);
            if t.milestone {
                let cx = (x_of(t.start) + x_of(t.end)) / 2.0;
                let r = Self::BAR_HEIGHT / 2.0 + 1.0;
                frames.push(EmMermaidRect {
                    x: cx - r,
                    y: mid - r,
                    width: 2.0 * r,
                    height: 2.0 * r,
                });
                let label_x = cx + r + 6.0;
                right = right.max(label_x + label_width);
                ops.push(DrawOp::Milestone {
                    cx,
                    mid,
                    r,
                    fill,
                    stroke,
                    name: t.name.clone(),
                    label_x,
                });
                continue;
            }
            let x0 = x_of(t.start);
            let w = (x_of(t.end) - x0).max(2.0);
            let bar = EmMermaidRect {
                x: x0,
                y: mid - Self::BAR_HEIGHT / 2.0,
                width: w,
                height: Self::BAR_HEIGHT,
            };
            frames.push(bar);
            let (label_x, anchor, color) = if label_width + 12.0 <= w {
                (bar.mid_x(), "middle", text_color)
            } else if bar.max_x() + 6.0 + label_width > left + Self::CHART_WIDTH
                && bar.x - 6.0 - label_width >= left
            {
                (bar.x - 6.0, "end", theme.text.clone())
            } else {
                right = right.max(bar.max_x() + 6.0 + label_width);
                (bar.max_x() + 6.0, "start", theme.text.clone())
            };
            ops.push(DrawOp::Bar {
                bar,
                fill,
                fill_opacity,
                stroke,
                name: t.name.clone(),
                label_x,
                mid,
                anchor,
                color,
            });
        }

        let axis_height = 8.0 + line_height(small) + 4.0;
        let mut svg = SvgBuilder::new(theme.clone());
        let size = svg.begin_diagram(
            EmMermaidSize {
                width: right,
                height: rows_bottom + axis_height,
            },
            self.title.as_deref(),
            16.0,
        );

        for (k, &(top, height, _)) in bands.iter().enumerate() {
            if k % 2 == 0 {
                svg.rect(
                    EmMermaidRect {
                        x: 0.0,
                        y: top,
                        width: left + Self::CHART_WIDTH,
                        height,
                    },
                    0.0,
                    &theme.note_fill,
                    None,
                    None,
                    None,
                    None,
                );
            }
        }
        for &(top, height, section) in &bands {
            let lines = &wrapped[section];
            if !lines.is_empty() {
                svg.lines(
                    lines,
                    8.0,
                    top + height / 2.0 - lh_section * lines.len() as f64 / 2.0,
                    "start",
                    Self::SECTION_SIZE,
                    true,
                    None,
                );
            }
        }
        for (i, &t) in ticks.times.iter().enumerate() {
            let tx = x_of(t);
            svg.line(
                EmMermaidPoint { x: tx, y: 0.0 },
                EmMermaidPoint {
                    x: tx,
                    y: rows_bottom,
                },
                &theme.line,
                0.75,
                Some("2 3"),
            );
            svg.line(
                EmMermaidPoint {
                    x: tx,
                    y: rows_bottom,
                },
                EmMermaidPoint {
                    x: tx,
                    y: rows_bottom + 5.0,
                },
                &theme.muted,
                1.0,
                None,
            );
            svg.text(
                &tick_labels[i],
                tx,
                rows_bottom + 8.0 + line_height(small) / 2.0,
                "middle",
                small,
                false,
                false,
                false,
                Some(&theme.muted),
            );
        }
        svg.line(
            EmMermaidPoint {
                x: left,
                y: rows_bottom,
            },
            EmMermaidPoint {
                x: left + Self::CHART_WIDTH,
                y: rows_bottom,
            },
            &theme.muted,
            1.0,
            None,
        );

        for op in ops {
            match op {
                DrawOp::Milestone {
                    cx,
                    mid,
                    r,
                    fill,
                    stroke,
                    name,
                    label_x,
                } => {
                    svg.polygon(
                        &[
                            EmMermaidPoint { x: cx, y: mid - r },
                            EmMermaidPoint { x: cx + r, y: mid },
                            EmMermaidPoint { x: cx, y: mid + r },
                            EmMermaidPoint { x: cx - r, y: mid },
                        ],
                        &fill,
                        stroke.as_deref(),
                        stroke.as_ref().map(|_| 1.5),
                        None,
                    );
                    svg.text(
                        &name, label_x, mid, "start", small, false, false, false, None,
                    );
                }
                DrawOp::Bar {
                    bar,
                    fill,
                    fill_opacity,
                    stroke,
                    name,
                    label_x,
                    mid,
                    anchor,
                    color,
                } => {
                    svg.rect(
                        bar,
                        3.0,
                        &fill,
                        stroke.as_deref(),
                        stroke.as_ref().map(|_| 1.5),
                        None,
                        fill_opacity,
                    );
                    svg.text(
                        &name,
                        label_x,
                        mid,
                        anchor,
                        small,
                        false,
                        false,
                        false,
                        Some(&color),
                    );
                }
            }
        }
        svg.end_diagram();

        EmMermaidDrawing {
            svg: svg.document(size, self.title.as_deref()),
            node_frames: frames,
            texts: svg.texts,
        }
    }

    fn paint(t: &EmGanttTask, theme: &EmMermaidTheme) -> (String, Option<f64>, Option<String>) {
        let accent = theme.series_color(if t.crit { 7 } else { 0 }).to_string();
        if t.done {
            return (theme.line.clone(), None, t.crit.then_some(accent));
        }
        if t.active {
            return (accent.clone(), Some(0.25), Some(accent));
        }
        (accent, None, None)
    }
}
