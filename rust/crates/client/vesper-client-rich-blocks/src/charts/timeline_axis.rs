//! Axis math for the `timeline` card: evenly spaced ticks, value-to-fraction mapping and tick
//! labels (durations for numeric axes, UTC dates for dated ones). Lives beside the chart axis
//! helpers because it formats with the same compact numbers and units.

use super::json;
use crate::comparisons::{RbTimelineAxisMode, RbTimelineItem, RbTimelineSpec};

/// One labelled position along a timeline axis.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbTimelineTick {
    /// Position along the axis, `0.0` (start) to `1.0` (end).
    pub fraction: f64,
    pub label: String,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DAY: f64 = 86_400.0;

#[uniffi::export]
impl RbTimelineItem {
    /// Point events (and spans that end at or before their start) draw as a marker, not a bar.
    pub fn is_point(&self) -> bool {
        self.end.is_none_or(|end| end <= self.start)
    }
}

#[uniffi::export]
impl RbTimelineSpec {
    /// Evenly spaced adaptive ticks, labelled from milliseconds up to years.
    pub fn axis_ticks(&self, count: u32) -> Vec<RbTimelineTick> {
        let steps = count.max(2);
        let span = self.span();
        (0..steps)
            .map(|i| {
                let fraction = f64::from(i) / f64::from(steps - 1);
                RbTimelineTick {
                    fraction,
                    label: self.format_tick(self.min_value + fraction * span, span),
                }
            })
            .collect()
    }

    /// Where `value` falls on the axis, clamped to `0.0...1.0`.
    pub fn fraction(&self, value: f64) -> f64 {
        ((value - self.min_value) / self.span()).clamp(0.0, 1.0)
    }
}

impl RbTimelineSpec {
    fn span(&self) -> f64 {
        (self.max_value - self.min_value).max(1e-9)
    }

    fn format_tick(&self, value: f64, span: f64) -> String {
        if self.mode == RbTimelineAxisMode::Numeric {
            return match self.unit.to_lowercase().as_str() {
                "ms" if span >= 120_000.0 => format!("{:.1}m", value / 60_000.0),
                "ms" if span >= 2_000.0 => format!("{:.1}s", value / 1_000.0),
                "ms" => format!("{}ms", value.round() as i64),
                "s" | "sec" if span >= 7200.0 => format!("{:.1}h", value / 3600.0),
                "s" | "sec" if span >= 120.0 => format!("{:.1}m", value / 60.0),
                "s" | "sec" => format!("{value:.1}s"),
                _ => json::with_unit(&json::compact_number(value), Some(&self.unit)),
            };
        }
        let secs = value.floor() as i64;
        let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
        let in_day = secs.rem_euclid(86_400);
        let (hour, minute, second) = (in_day / 3600, in_day % 3600 / 60, in_day % 60);
        let month = MONTHS[month as usize - 1];
        if span <= 120.0 {
            format!("{hour:02}:{minute:02}:{second:02}")
        } else if span <= DAY {
            format!("{hour:02}:{minute:02}")
        } else if span <= DAY * 7.0 {
            format!("{month} {day} {hour:02}:{minute:02}")
        } else if span <= DAY * 120.0 {
            format!("{month} {day}")
        } else if span <= DAY * 730.0 {
            format!("{month} {year:04}")
        } else {
            format!("{year:04}")
        }
    }
}

/// Proleptic Gregorian `(year, month 1-12, day 1-31)` for days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: RbTimelineAxisMode, unit: &str, min: f64, max: f64) -> RbTimelineSpec {
        RbTimelineSpec {
            title: None,
            subtitle: None,
            mode,
            unit: unit.into(),
            lanes: Vec::new(),
            items: Vec::new(),
            min_value: min,
            max_value: max,
        }
    }

    fn labels(spec: &RbTimelineSpec) -> Vec<String> {
        spec.axis_ticks(3).into_iter().map(|t| t.label).collect()
    }

    #[test]
    fn numeric_axes_scale_ms_and_seconds_by_span() {
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "ms", 0.0, 1000.0)),
            ["0ms", "500ms", "1000ms"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "ms", 0.0, 4000.0)),
            ["0.0s", "2.0s", "4.0s"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "MS", 0.0, 240_000.0)),
            ["0.0m", "2.0m", "4.0m"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "s", 0.0, 60.0)),
            ["0.0s", "30.0s", "60.0s"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "sec", 0.0, 600.0)),
            ["0.0m", "5.0m", "10.0m"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "s", 0.0, 14_400.0)),
            ["0.0h", "2.0h", "4.0h"]
        );
        assert_eq!(
            labels(&spec(RbTimelineAxisMode::Numeric, "tok", 0.0, 2000.0)),
            ["0 tok", "1K tok", "2K tok"]
        );
    }

    #[test]
    fn date_axes_pick_a_format_by_span_in_utc() {
        // 2026-03-05 14:07:09 UTC
        let t = 1_772_719_629.0;
        let at = |span: f64| {
            spec(RbTimelineAxisMode::Date, "", t, t + span).axis_ticks(2)[0]
                .label
                .clone()
        };
        assert_eq!(at(60.0), "14:07:09");
        assert_eq!(at(3600.0), "14:07");
        assert_eq!(at(DAY * 3.0), "Mar 5 14:07");
        assert_eq!(at(DAY * 30.0), "Mar 5");
        assert_eq!(at(DAY * 400.0), "Mar 2026");
        assert_eq!(at(DAY * 2000.0), "2026");
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    #[test]
    fn fraction_clamps_and_degenerate_spans_do_not_divide_by_zero() {
        let s = spec(RbTimelineAxisMode::Numeric, "", 10.0, 20.0);
        assert_eq!(s.fraction(15.0), 0.5);
        assert_eq!(s.fraction(-5.0), 0.0);
        assert_eq!(s.fraction(99.0), 1.0);
        let flat = spec(RbTimelineAxisMode::Numeric, "", 5.0, 5.0);
        assert_eq!(flat.fraction(5.0), 0.0);
        assert_eq!(flat.axis_ticks(0).len(), 2);
    }

    #[test]
    fn spans_that_end_at_their_start_are_points() {
        let item = |end| RbTimelineItem {
            id: 0,
            label: String::new(),
            lane: String::new(),
            start: 5.0,
            end,
            annotation: None,
            tone: None,
        };
        assert!(item(None).is_point());
        assert!(item(Some(5.0)).is_point());
        assert!(!item(Some(6.0)).is_point());
    }
}
