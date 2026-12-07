//! `timeline` / `waterfall`: parses dated or numeric timelines with lanes, point events (`at`),
//! spans (`start` + `end` or `duration`/`durationMs`), and annotations.

use serde_json::Value;

use super::json;
use crate::rich_blocks::RbError;

const MAX_ITEMS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbTimelineAxisMode {
    Date,
    Numeric,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbTimelineItem {
    pub id: u32,
    pub label: String,
    pub lane: String,
    /// Start value (epoch seconds for `Date`, raw numeric unit for `Numeric`).
    pub start: f64,
    /// End value; `None` for point events.
    pub end: Option<f64>,
    pub annotation: Option<String>,
    pub tone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbTimelineSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub mode: RbTimelineAxisMode,
    pub unit: String,
    pub lanes: Vec<String>,
    pub items: Vec<RbTimelineItem>,
    pub min_value: f64,
    pub max_value: f64,
}

#[uniffi::export]
pub fn parse_rb_timeline(source: String) -> Result<RbTimelineSpec, RbError> {
    let obj = json::object(&source, "This timeline block isn't valid JSON.")?;

    let raw_items = obj
        .get("items")
        .and_then(|v| v.as_array())
        .or_else(|| obj.get("events").and_then(|v| v.as_array()));
    let raw_items = match raw_items {
        Some(a) if !a.is_empty() && a.len() <= MAX_ITEMS => a,
        _ => {
            return Err(RbError::invalid("A timeline block needs 1 to 200 items."));
        }
    };

    let declared_lanes: Vec<String> = obj
        .get("lanes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| json::trimmed_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();

    let mut parsed_items = Vec::with_capacity(raw_items.len());
    let mut saw_date = false;
    let mut saw_numeric = false;

    for (idx, raw) in raw_items.iter().enumerate() {
        let Some(item) = raw.as_object() else {
            return Err(RbError::invalid(format!(
                "Timeline item {} needs a label.",
                idx + 1
            )));
        };
        let Some(label) = json::trimmed_string(item.get("label"))
            .or_else(|| json::trimmed_string(item.get("title")))
        else {
            return Err(RbError::invalid(format!(
                "Timeline item {} needs a label.",
                idx + 1
            )));
        };
        let lane = json::trimmed_string(item.get("lane"))
            .or_else(|| json::trimmed_string(item.get("group")))
            .unwrap_or_else(|| "Timeline".into());

        let (start_val, end_val) = if let Some(at_val) = item.get("at") {
            let Some((val, is_date)) = parse_time_value(at_val) else {
                return Err(RbError::invalid(format!(
                    "Timeline item \"{label}\" has an invalid 'at' timestamp."
                )));
            };
            if is_date {
                saw_date = true;
            } else {
                saw_numeric = true;
            }
            (val, None)
        } else if let Some(s_val) = item.get("start") {
            let Some((start, is_date)) = parse_time_value(s_val) else {
                return Err(RbError::invalid(format!(
                    "Timeline item \"{label}\" has an invalid 'start' timestamp."
                )));
            };
            if is_date {
                saw_date = true;
            } else {
                saw_numeric = true;
            }
            let end = if let Some(e_val) = item.get("end") {
                let Some((end, end_is_date)) = parse_time_value(e_val) else {
                    return Err(RbError::invalid(format!(
                        "Timeline item \"{label}\" has an invalid 'end' timestamp."
                    )));
                };
                if end_is_date {
                    saw_date = true;
                } else {
                    saw_numeric = true;
                }
                Some(start.max(end))
            } else {
                json::double(item.get("duration"))
                    .or_else(|| json::double(item.get("durationMs")))
                    .map(|dur| start + dur.max(0.0))
            };
            (start, end)
        } else {
            return Err(RbError::invalid(format!(
                "Timeline item \"{label}\" needs either 'at' or 'start'."
            )));
        };

        let annotation = json::trimmed_string(item.get("annotation"))
            .or_else(|| {
                json::double(item.get("tokens"))
                    .map(|tok| format!("{} tok", json::compact_number(tok)))
            })
            .or_else(|| json::trimmed_string(item.get("metric")));

        parsed_items.push(RbTimelineItem {
            id: idx as u32,
            label,
            lane,
            start: start_val,
            end: end_val,
            annotation,
            tone: json::trimmed_string(item.get("tone")),
        });
    }

    if saw_date && saw_numeric {
        return Err(RbError::invalid(
            "Timeline items cannot mix ISO dates and raw numeric offsets.",
        ));
    }

    let mode = if saw_date {
        RbTimelineAxisMode::Date
    } else {
        RbTimelineAxisMode::Numeric
    };
    let unit = json::trimmed_string(obj.get("unit")).unwrap_or_else(|| {
        if mode == RbTimelineAxisMode::Date {
            "date".into()
        } else {
            "ms".into()
        }
    });

    let mut lanes = declared_lanes;
    for item in &parsed_items {
        if !lanes.contains(&item.lane) {
            lanes.push(item.lane.clone());
        }
    }

    let min_value = parsed_items
        .iter()
        .map(|i| i.start)
        .fold(f64::INFINITY, f64::min);
    let min_value = if min_value.is_finite() {
        min_value
    } else {
        0.0
    };
    let mut max_value = parsed_items
        .iter()
        .map(|i| i.end.unwrap_or(i.start))
        .fold(f64::NEG_INFINITY, f64::max);
    if !max_value.is_finite() {
        max_value = min_value;
    }
    if max_value <= min_value {
        max_value = min_value
            + if mode == RbTimelineAxisMode::Date {
                3600.0
            } else {
                100.0
            };
    }

    Ok(RbTimelineSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        mode,
        unit,
        lanes,
        items: parsed_items,
        min_value,
        max_value,
    })
}

fn parse_time_value(raw: &Value) -> Option<(f64, bool)> {
    if let Some(d) = json::double(Some(raw)) {
        return Some((d, false));
    }
    let str_val = json::trimmed_string(Some(raw))?;
    if let Ok(num) = str_val.parse::<f64>()
        && num.is_finite()
    {
        return Some((num, false));
    }
    if let Some(epoch) = parse_iso8601_internet_datetime(&str_val) {
        return Some((epoch, true));
    }
    if let Some(epoch) = parse_utc_date_fallback(&str_val) {
        return Some((epoch, true));
    }
    None
}

/// Parses RFC 3339 / ISO 8601 internet datetimes (`YYYY-MM-DD[T|t]HH:MM:SS(.frac)?(Z|z|[+-]HH:?MM)`).
fn parse_iso8601_internet_datetime(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    // Minimum: YYYY-MM-DDTHH:MM:SSZ (20 bytes)
    if bytes.len() < 20 {
        return None;
    }
    let (year, month, day) = parse_ymd(&s[0..10])?;
    if !matches!(bytes[10], b'T' | b't') {
        return None;
    }
    let (hour, minute, second) = parse_hms(&s[11..19])?;

    let mut rest = &s[19..];
    let mut frac_secs = 0.0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return None;
        }
        let frac_str = &after_dot[..digits_len];
        let mut scale = 0.1;
        for b in frac_str.bytes() {
            frac_secs += f64::from(b - b'0') * scale;
            scale *= 0.1;
        }
        rest = &after_dot[digits_len..];
    }

    let tz_offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else {
        let sign = rest.bytes().next().and_then(|b| match b {
            b'+' => Some(1i64),
            b'-' => Some(-1i64),
            _ => None,
        })?;
        let tz = &rest[1..];
        let (tz_h, tz_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (parse_u32_exact(&tz[0..2])?, parse_u32_exact(&tz[3..5])?)
        } else if tz.len() == 4 {
            (parse_u32_exact(&tz[0..2])?, parse_u32_exact(&tz[2..4])?)
        } else {
            return None;
        };
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        sign * (i64::from(tz_h) * 3600 + i64::from(tz_m) * 60)
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - tz_offset_secs;
    Some(secs as f64 + frac_secs)
}

/// Parses UTC fallback formats: `yyyy-MM-dd HH:mm:ss`, `yyyy-MM-dd HH:mm`, `yyyy-MM-dd`, `yyyy-MM`, `yyyy`.
fn parse_utc_date_fallback(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let (year, month, day, hour, minute, second) = match bytes.len() {
        19 if bytes[10] == b' ' => {
            let (y, m, d) = parse_ymd(&s[0..10])?;
            let (hh, mm, ss) = parse_hms(&s[11..19])?;
            (y, m, d, hh, mm, ss)
        }
        16 if bytes[10] == b' ' && bytes[13] == b':' => {
            let (y, m, d) = parse_ymd(&s[0..10])?;
            let hh = parse_u32_exact(&s[11..13])?;
            let mm = parse_u32_exact(&s[14..16])?;
            if hh > 23 || mm > 59 {
                return None;
            }
            (y, m, d, hh, mm, 0)
        }
        10 => {
            let (y, m, d) = parse_ymd(s)?;
            (y, m, d, 0, 0, 0)
        }
        7 if bytes[4] == b'-' => {
            let y = parse_u32_exact(&s[0..4])? as i64;
            let m = parse_u32_exact(&s[5..7])?;
            if !(1..=12).contains(&m) {
                return None;
            }
            (y, m, 1, 0, 0, 0)
        }
        4 => {
            let y = parse_u32_exact(s)? as i64;
            (y, 1, 1, 0, 0, 0)
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    Some(secs as f64)
}

fn parse_ymd(s: &str) -> Option<(i64, u32, u32)> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y = parse_u32_exact(&s[0..4])? as i64;
    let m = parse_u32_exact(&s[5..7])?;
    let d = parse_u32_exact(&s[8..10])?;
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    let bytes = s.as_bytes();
    if bytes.len() != 8 || bytes[2] != b':' || bytes[5] != b':' {
        return None;
    }
    let hh = parse_u32_exact(&s[0..2])?;
    let mm = parse_u32_exact(&s[3..5])?;
    let ss = parse_u32_exact(&s[6..8])?;
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    Some((hh, mm, ss))
}

fn parse_u32_exact(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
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

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01 in the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_waterfall_with_tokens_and_point_events() {
        let json = r#"{
            "title": "Run Tool Waterfall",
            "unit": "ms",
            "items": [
                {"label": "read_file", "lane": "Explorer", "start": 0, "end": 420, "tokens": 1200},
                {"label": "run_tests", "lane": "Build", "start": 450, "durationMs": 1400, "annotation": "3.4k tok"},
                {"label": "commit", "lane": "Build", "at": 1900}
            ]
        }"#;
        let spec = parse_rb_timeline(json.into()).unwrap();
        assert_eq!(spec.mode, RbTimelineAxisMode::Numeric);
        assert_eq!(spec.unit, "ms");
        assert_eq!(spec.lanes, vec!["Explorer", "Build"]);
        assert_eq!(spec.items[0].annotation.as_deref(), Some("1.2K tok"));
        assert_eq!(spec.items[1].end, Some(1850.0));
        assert_eq!(spec.items[2].end, None);
        assert_eq!(spec.min_value, 0.0);
        assert_eq!(spec.max_value, 1900.0);
    }

    #[test]
    fn parses_date_formats_and_iso8601() {
        let json = r#"{
            "title": "Roadmap",
            "items": [
                {"label": "v1", "start": "2024-01-01", "end": "2025-06-01"},
                {"label": "v2", "start": "2026-01-01T00:00:00Z", "end": "2026-01-01T01:30:00.5+01:00"},
                {"label": "v3", "at": "2026-02-28 12:30"}
            ]
        }"#;
        let spec = parse_rb_timeline(json.into()).unwrap();
        assert_eq!(spec.mode, RbTimelineAxisMode::Date);
        assert_eq!(spec.unit, "date");
        // 2024-01-01T00:00:00Z = 1704067200
        assert_eq!(spec.items[0].start, 1_704_067_200.0);
        // 2026-01-01T01:30:00.5+01:00 == 2026-01-01T00:30:00.5Z (start + 1800.5s)
        assert_eq!(spec.items[1].end.unwrap() - spec.items[1].start, 1800.5);
    }

    #[test]
    fn expands_zero_span_range() {
        let num = parse_rb_timeline(r#"{"items":[{"label":"pt","at":50}]}"#.into()).unwrap();
        assert_eq!(num.min_value, 50.0);
        assert_eq!(num.max_value, 150.0);

        let dt =
            parse_rb_timeline(r#"{"items":[{"label":"pt","at":"2024-01-01"}]}"#.into()).unwrap();
        assert_eq!(dt.max_value - dt.min_value, 3600.0);
    }

    #[test]
    fn rejects_invalid_and_mixed_timelines() {
        assert_eq!(
            parse_rb_timeline("bad".into()).unwrap_err(),
            RbError::invalid("This timeline block isn't valid JSON.")
        );
        assert_eq!(
            parse_rb_timeline(r#"{"items":[]}"#.into()).unwrap_err(),
            RbError::invalid("A timeline block needs 1 to 200 items.")
        );
        assert_eq!(
            parse_rb_timeline(r#"{"items":[{"label":"bad","at":"nope"}]}"#.into()).unwrap_err(),
            RbError::invalid("Timeline item \"bad\" has an invalid 'at' timestamp.")
        );
        assert_eq!(
            parse_rb_timeline(
                r#"{"items":[{"label":"a","at":"2024-01-01"},{"label":"b","at":100}]}"#.into()
            )
            .unwrap_err(),
            RbError::invalid("Timeline items cannot mix ISO dates and raw numeric offsets.")
        );
        // Invalid leap day
        assert!(
            parse_rb_timeline(r#"{"items":[{"label":"bad","at":"2023-02-29"}]}"#.into()).is_err()
        );
        // Valid leap day
        assert!(
            parse_rb_timeline(r#"{"items":[{"label":"ok","at":"2024-02-29"}]}"#.into()).is_ok()
        );
    }
}
