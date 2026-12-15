//! Pure domain logic for Reports (Costs & Highlights): UTC date range presets/validation,
//! micros currency formatting, stacked series folding (top N + Other), routing highlights
//! aggregation, and nav commands (`ReportsLogic.swift`).

use std::collections::{HashMap, HashSet};
use vesper_client_api::generated::domain_schemas::DomainInt;
use vesper_client_api::generated::schemas::{CostDay, CostPart, HighlightsBucket};

pub const MAX_RANGE_DAYS: i64 = 366;
pub const OTHER_KEY: &str = "Other";

const SHORT_MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const SHORT_WEEKDAYS: &[&str] = &["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max", ""];

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsReportsDateRange {
    pub from: String,
    pub to: String,
}

// Counts below are `DomainInt` so Swift reads them as `Int`, like the API records they come from.

/// One day's bar: its segments are the series keys, in order, with that day's spend.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsReportsStackedBar {
    pub date: String,
    pub runs: DomainInt,
    pub total_micros: DomainInt,
    pub segments: Vec<CostPart>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsReportsStackedSeriesResult {
    pub keys: Vec<String>,
    pub bars: Vec<ShWsReportsStackedBar>,
    pub totals: Vec<CostPart>,
}

/// One bar segment of the daily spend chart.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsReportsChartPoint {
    pub date: String,
    pub series_key: String,
    pub series_label: String,
    pub dollars: f64,
    pub cost_micros: DomainInt,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsReportsHighlightRow {
    pub key: String,
    pub label: String,
    pub turns: DomainInt,
    pub automatic: DomainInt,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShWsReportsHighlightsSummary {
    pub turns: DomainInt,
    pub automatic: DomainInt,
    pub chosen: DomainInt,
    pub unknown: DomainInt,
    pub raised: DomainInt,
    pub adjusted: DomainInt,
    pub timed: DomainInt,
    pub average_ms: Option<f64>,
    pub personas: Vec<ShWsReportsHighlightRow>,
    pub models: Vec<ShWsReportsHighlightRow>,
    pub efforts: Vec<ShWsReportsHighlightRow>,
    pub levels: Vec<ShWsReportsHighlightRow>,
    pub reasons: Vec<ShWsReportsHighlightRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsReportsNavAction {
    SelectTab { tab: String },
    SelectRange { preset: String },
    SelectGroup { group_by: String },
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year, m, d)
}

fn format_ymd(y: i64, m: i64, d: i64) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn parse_ymd_days(ymd: &str) -> Option<(i64, i64, i64, i64)> {
    let parts: Vec<&str> = ymd.split('-').collect();
    if parts.len() != 3 || parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    let (cy, cm, cd) = civil_from_days(days);
    if cy != y || cm != m || cd != d {
        return None;
    }
    Some((y, m, d, days))
}

#[uniffi::export]
pub fn sh_ws_reports_utc_day(epoch: f64) -> String {
    let days = (epoch / 86_400.0).floor() as i64;
    let (y, m, d) = civil_from_days(days);
    format_ymd(y, m, d)
}

#[uniffi::export]
pub fn sh_ws_reports_parse_utc_day_epoch(ymd: String) -> Option<f64> {
    let (_, _, _, days) = parse_ymd_days(&ymd)?;
    Some((days as f64) * 86_400.0)
}

#[uniffi::export]
pub fn sh_ws_reports_preset_range(days: i64, now_epoch: f64) -> ShWsReportsDateRange {
    let clamped = days.max(1);
    let today_days = (now_epoch / 86_400.0).floor() as i64;
    let from_days = today_days - (clamped - 1);
    let (fy, fm, fd) = civil_from_days(from_days);
    let (ty, tm, td) = civil_from_days(today_days);
    ShWsReportsDateRange {
        from: format_ymd(fy, fm, fd),
        to: format_ymd(ty, tm, td),
    }
}

#[uniffi::export]
pub fn sh_ws_reports_range_error(from: String, to: String) -> Option<String> {
    let (Some((_, _, _, start)), Some((_, _, _, end))) =
        (parse_ymd_days(&from), parse_ymd_days(&to))
    else {
        return Some("Pick a start and end day.".to_string());
    };
    let span = (end - start) + 1;
    if span < 1 {
        return Some("The end day must not be before the start day.".to_string());
    }
    if span > MAX_RANGE_DAYS {
        return Some(format!("A range is at most {MAX_RANGE_DAYS} days."));
    }
    None
}

#[uniffi::export]
pub fn sh_ws_reports_format_utc_short_day(ymd: String) -> String {
    let Some((_, m, d, _)) = parse_ymd_days(&ymd) else {
        return ymd;
    };
    format!("{} {d}", SHORT_MONTHS[(m - 1) as usize])
}

#[uniffi::export]
pub fn sh_ws_reports_format_utc_weekday(ymd: String) -> String {
    let Some((_, m, d, days)) = parse_ymd_days(&ymd) else {
        return ymd;
    };
    // 1970-01-01 was Thursday (index 4).
    let dow = (days + 4).rem_euclid(7) as usize;
    format!(
        "{}, {} {d}",
        SHORT_WEEKDAYS[dow],
        SHORT_MONTHS[(m - 1) as usize]
    )
}

#[uniffi::export]
pub fn sh_ws_reports_format_utc_year_day(ymd: String) -> String {
    let Some((y, m, d, _)) = parse_ymd_days(&ymd) else {
        return ymd;
    };
    format!("{} {d}, {y:04}", SHORT_MONTHS[(m - 1) as usize])
}

fn format_grouped_two_decimals(value: f64) -> String {
    let neg = value < 0.0;
    let fixed = format!("{:.2}", value.abs());
    let (int_part, frac_part) = fixed.split_once('.').unwrap_or((&fixed, "00"));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (i, ch) in int_part.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let int_grouped: String = grouped.chars().rev().collect();
    if neg {
        format!("-{int_grouped}.{frac_part}")
    } else {
        format!("{int_grouped}.{frac_part}")
    }
}

#[uniffi::export]
pub fn sh_ws_reports_usd(micros: i64) -> String {
    let value = (micros as f64) / 1_000_000.0;
    if value > 0.0 && value < 0.01 {
        if value < 0.001 {
            return "< $0.001".to_string();
        }
        let millis = (micros + 500) / 1000;
        return format!("${:.3}", (millis as f64) / 1000.0);
    }
    format!("${}", format_grouped_two_decimals(value))
}

#[uniffi::export]
pub fn sh_ws_reports_spend_label(micros: i64, unpriced_runs: i64) -> String {
    if unpriced_runs > 0 {
        if micros > 0 {
            format!("\u{2265} {}", sh_ws_reports_usd(micros))
        } else {
            "Unknown".to_string()
        }
    } else {
        sh_ws_reports_usd(micros)
    }
}

#[uniffi::export]
pub fn sh_ws_reports_share(part: i64, total: i64) -> String {
    if total <= 0 {
        return "\u{2013}".to_string();
    }
    format!("{:.1}%", ((part as f64) / (total as f64)) * 100.0)
}

#[uniffi::export]
pub fn sh_ws_reports_cost_per_point(micros: i64, points: Option<i64>) -> Option<String> {
    let pts = points?;
    if pts <= 0 {
        return None;
    }
    let per_point = ((micros as f64) / (pts as f64)).round() as i64;
    Some(sh_ws_reports_usd(per_point))
}

#[uniffi::export]
pub fn sh_ws_reports_compact_count(value: i64) -> String {
    let abs_val = value.unsigned_abs();
    if abs_val >= 1_000_000 {
        format!("{:.1}M", (value as f64) / 1_000_000.0)
    } else if abs_val >= 1_000 {
        format!("{:.1}k", (value as f64) / 1_000.0)
    } else {
        value.to_string()
    }
}

#[uniffi::export]
pub fn sh_ws_reports_series_label(
    key: String,
    by: String,
    agent_names: HashMap<String, String>,
) -> String {
    series_label(key, &by, &agent_names)
}

fn series_label(key: String, by: &str, agent_names: &HashMap<String, String>) -> String {
    if key == OTHER_KEY {
        return OTHER_KEY.to_string();
    }
    if by == "agents" {
        return agent_names.get(&key).cloned().unwrap_or(key);
    }
    if let Some((_, model)) = key.split_once('/') {
        return model.to_string();
    }
    key
}

/// The day's breakdown `by` groups on: `agents`, else `models`.
fn cost_day_parts<'a>(day: &'a CostDay, by: &str) -> &'a [CostPart] {
    if by == "agents" {
        &day.agents
    } else {
        &day.models
    }
}

/// Top `top` most expensive keys over the range, folding the rest into `Other`. `by` picks the
/// day's `agents` or `models` breakdown.
#[uniffi::export]
pub fn sh_ws_reports_stack_series(
    days: Vec<CostDay>,
    by: String,
    top: i64,
) -> ShWsReportsStackedSeriesResult {
    let top_n = top.max(0) as usize;
    let mut totals: HashMap<String, i64> = HashMap::new();
    for day in &days {
        for part in cost_day_parts(day, &by) {
            *totals.entry(part.key.clone()).or_insert(0) += part.cost_micros.0;
        }
    }
    let mut ranked: Vec<(String, i64)> = totals
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    ranked.sort_by(|a, b| {
        if a.1 != b.1 {
            b.1.cmp(&a.1)
        } else {
            a.0.cmp(&b.0)
        }
    });

    let keep_count = if ranked.len() > top_n {
        top_n.saturating_sub(1)
    } else {
        ranked.len()
    };
    let kept: Vec<&(String, i64)> = ranked.iter().take(keep_count).collect();
    let kept_set: HashSet<&str> = kept.iter().map(|(k, _)| k.as_str()).collect();
    let mut keys: Vec<String> = kept.iter().map(|(k, _)| k.clone()).collect();
    if ranked.len() > keep_count {
        keys.push(OTHER_KEY.to_string());
    }

    let bars: Vec<ShWsReportsStackedBar> = days
        .iter()
        .map(|day| {
            let mut day_parts: HashMap<&str, i64> = HashMap::new();
            for part in cost_day_parts(day, &by) {
                let k = if kept_set.contains(part.key.as_str()) {
                    part.key.as_str()
                } else {
                    OTHER_KEY
                };
                *day_parts.entry(k).or_insert(0) += part.cost_micros.0;
            }
            let segments = keys
                .iter()
                .map(|k| CostPart {
                    key: k.clone(),
                    cost_micros: DomainInt(*day_parts.get(k.as_str()).unwrap_or(&0)),
                })
                .collect();
            ShWsReportsStackedBar {
                date: day.date.clone(),
                runs: day.runs,
                total_micros: day.cost_micros,
                segments,
            }
        })
        .collect();

    let other_total: i64 = ranked.iter().skip(keep_count).map(|(_, v)| *v).sum();
    let series_totals: Vec<CostPart> = keys
        .iter()
        .map(|k| CostPart {
            key: k.clone(),
            cost_micros: DomainInt(if k == OTHER_KEY {
                other_total
            } else {
                *totals.get(k).unwrap_or(&0)
            }),
        })
        .collect();

    ShWsReportsStackedSeriesResult {
        keys,
        bars,
        totals: series_totals,
    }
}

/// The chart's bar segments: every segment with spend, labelled for its series.
#[uniffi::export]
pub fn sh_ws_reports_chart_points(
    stacked: ShWsReportsStackedSeriesResult,
    by: String,
    agent_names: HashMap<String, String>,
) -> Vec<ShWsReportsChartPoint> {
    let mut points = Vec::new();
    for bar in stacked.bars {
        for seg in bar.segments {
            if seg.cost_micros.0 <= 0 {
                continue;
            }
            points.push(ShWsReportsChartPoint {
                date: bar.date.clone(),
                series_label: series_label(seg.key.clone(), &by, &agent_names),
                series_key: seg.key,
                dollars: (seg.cost_micros.0 as f64) / 1_000_000.0,
                cost_micros: seg.cost_micros,
            });
        }
    }
    points
}

#[uniffi::export]
pub fn sh_ws_reports_axis_max(max_micros: i64) -> i64 {
    if max_micros <= 0 {
        return 1_000_000;
    }
    let v = (max_micros as f64) / 1_000_000.0;
    let mag = 10.0_f64.powf(v.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|&s| s * mag >= v)
        .unwrap_or(10.0);
    (step * mag * 1_000_000.0).round() as i64
}

#[uniffi::export]
pub fn sh_ws_reports_effort_name(raw: String) -> String {
    match raw.as_str() {
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "Extra high".to_string(),
        "max" => "Max".to_string(),
        "" => "Model default / unrecorded".to_string(),
        _ => raw,
    }
}

#[uniffi::export]
pub fn sh_ws_reports_reason_name(raw: String) -> String {
    match raw.as_str() {
        "confirmation" => "Go-ahead".to_string(),
        "effort_mismatch" => "Retry or edit".to_string(),
        _ => raw,
    }
}

#[uniffi::export]
pub fn sh_ws_reports_routing_highlights(
    buckets: Vec<HighlightsBucket>,
) -> ShWsReportsHighlightsSummary {
    let mut turns = 0_i64;
    let mut automatic = 0_i64;
    let mut chosen = 0_i64;
    let mut raised = 0_i64;
    let mut adjusted = 0_i64;
    let mut duration = 0_i64;
    let mut timed = 0_i64;

    let mut personas: HashMap<String, ShWsReportsHighlightRow> = HashMap::new();
    let mut models: HashMap<String, ShWsReportsHighlightRow> = HashMap::new();
    let mut efforts: HashMap<String, ShWsReportsHighlightRow> = HashMap::new();
    let mut levels: HashMap<String, ShWsReportsHighlightRow> = HashMap::new();
    let mut reasons: HashMap<String, ShWsReportsHighlightRow> = HashMap::new();

    let add = |map: &mut HashMap<String, ShWsReportsHighlightRow>,
               key: String,
               label: String,
               b_turns: i64,
               is_auto: bool| {
        let row = map.entry(key.clone()).or_insert(ShWsReportsHighlightRow {
            key,
            label,
            turns: DomainInt(0),
            automatic: DomainInt(0),
        });
        row.turns.0 += b_turns;
        if is_auto {
            row.automatic.0 += b_turns;
        }
    };

    for b in buckets {
        let b_turns = b.turns.0;
        turns += b_turns;
        duration += b.duration_ms.0;
        timed += b.timed_turns.0;
        let is_auto = !b.effort_level.is_empty();
        if is_auto {
            automatic += b_turns;
            if !b.reasons.is_empty() {
                raised += b_turns;
            }
            if !b.effort.is_empty() && b.effort != b.effort_level {
                adjusted += b_turns;
            }
            add(
                &mut levels,
                b.effort_level.clone(),
                sh_ws_reports_effort_name(b.effort_level.clone()),
                b_turns,
                true,
            );
            let unique_reasons: HashSet<String> = b.reasons.into_iter().collect();
            for reason in unique_reasons {
                add(
                    &mut reasons,
                    reason.clone(),
                    sh_ws_reports_reason_name(reason),
                    b_turns,
                    true,
                );
            }
        } else if !b.effort.is_empty() {
            chosen += b_turns;
        }
        add(&mut personas, b.persona_id, b.persona, b_turns, is_auto);
        let model_label = if b.model.is_empty() {
            "Unknown model".to_string()
        } else {
            let h = if b.harness.is_empty() {
                "Unknown harness"
            } else {
                &b.harness
            };
            format!("{} \u{00B7} {h}", b.model)
        };
        add(
            &mut models,
            format!("{}/{}", b.harness, b.model),
            model_label,
            b_turns,
            is_auto,
        );
        add(
            &mut efforts,
            b.effort.clone(),
            sh_ws_reports_effort_name(b.effort),
            b_turns,
            is_auto,
        );
    }

    let ranked = |map: HashMap<String, ShWsReportsHighlightRow>| -> Vec<ShWsReportsHighlightRow> {
        let mut v: Vec<_> = map.into_values().collect();
        v.sort_by(|a, b| {
            if a.turns != b.turns {
                b.turns.cmp(&a.turns)
            } else {
                a.key.cmp(&b.key)
            }
        });
        v
    };
    let ordered_efforts =
        |map: HashMap<String, ShWsReportsHighlightRow>| -> Vec<ShWsReportsHighlightRow> {
            let mut v: Vec<_> = map.into_values().collect();
            v.sort_by(|a, b| {
                let ia = EFFORT_ORDER
                    .iter()
                    .position(|&e| e == a.key)
                    .unwrap_or(EFFORT_ORDER.len());
                let ib = EFFORT_ORDER
                    .iter()
                    .position(|&e| e == b.key)
                    .unwrap_or(EFFORT_ORDER.len());
                if ia != ib {
                    ia.cmp(&ib)
                } else {
                    a.key.cmp(&b.key)
                }
            });
            v
        };

    ShWsReportsHighlightsSummary {
        turns: DomainInt(turns),
        automatic: DomainInt(automatic),
        chosen: DomainInt(chosen),
        unknown: DomainInt(turns - automatic - chosen),
        raised: DomainInt(raised),
        adjusted: DomainInt(adjusted),
        timed: DomainInt(timed),
        average_ms: if timed > 0 {
            Some((duration as f64) / (timed as f64))
        } else {
            None
        },
        personas: ranked(personas),
        models: ranked(models),
        efforts: ordered_efforts(efforts),
        levels: ordered_efforts(levels),
        reasons: ranked(reasons),
    }
}

#[uniffi::export]
pub fn sh_ws_reports_nav_action(
    command_kind: String,
    navigator_id: String,
    control_id: String,
    value: String,
) -> Option<ShWsReportsNavAction> {
    if navigator_id != "reports" {
        return None;
    }
    match command_kind.as_str() {
        "navPicker"
            if control_id == "reports-tab" && matches!(value.as_str(), "costs" | "highlights") =>
        {
            Some(ShWsReportsNavAction::SelectTab { tab: value })
        }
        "navFilter"
            if control_id == "reports-range"
                && matches!(value.as_str(), "7" | "30" | "90" | "custom") =>
        {
            Some(ShWsReportsNavAction::SelectRange { preset: value })
        }
        "navFilter"
            if control_id == "reports-group" && matches!(value.as_str(), "agents" | "models") =>
        {
            Some(ShWsReportsNavAction::SelectGroup { group_by: value })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn currency_axis_and_dates() {
        assert_eq!(sh_ws_reports_usd(412_370_000), "$412.37");
        assert_eq!(sh_ws_reports_usd(1_234_560_000), "$1,234.56");
        assert_eq!(sh_ws_reports_usd(4_500), "$0.005");
        assert_eq!(sh_ws_reports_usd(200), "< $0.001");
        assert_eq!(sh_ws_reports_spend_label(1_000_000, 1), "\u{2265} $1.00");
        assert_eq!(sh_ws_reports_spend_label(0, 1), "Unknown");
        assert_eq!(sh_ws_reports_share(1, 4), "25.0%");
        assert_eq!(sh_ws_reports_share(1, 0), "\u{2013}");
        assert_eq!(
            sh_ws_reports_cost_per_point(6_000_000, Some(3)).as_deref(),
            Some("$2.00")
        );
        assert_eq!(sh_ws_reports_axis_max(2_100_000), 2_500_000);
        assert_eq!(
            sh_ws_reports_range_error("2026-11-01".into(), "2026-11-10".into()),
            None
        );
        assert!(sh_ws_reports_range_error("2026-11-10".into(), "2026-11-01".into()).is_some());
        assert!(sh_ws_reports_range_error("2025-01-01".into(), "2026-11-01".into()).is_some());
        assert_eq!(
            sh_ws_reports_format_utc_short_day("2026-11-01".into()),
            "Nov 1"
        );
        assert_eq!(
            sh_ws_reports_format_utc_weekday("2026-11-01".into()),
            "Sun, Nov 1"
        );
    }

    #[test]
    fn stack_series_folds_into_other() {
        let part = |key: &str, micros: i64| CostPart {
            key: key.into(),
            cost_micros: DomainInt(micros),
        };
        let day = CostDay {
            date: "2026-11-01".into(),
            runs: DomainInt(3),
            cost_micros: DomainInt(900_000),
            agents: vec![
                part("a1", 500_000),
                part("a2", 300_000),
                part("a3", 100_000),
            ],
            models: vec![part("claude/opus", 900_000)],
        };
        let res = sh_ws_reports_stack_series(vec![day.clone()], "agents".into(), 2);
        assert_eq!(res.keys, vec!["a1", "Other"]);
        assert_eq!(res.totals[0].cost_micros, DomainInt(500_000));
        assert_eq!(res.totals[1].cost_micros, DomainInt(400_000));
        assert_eq!(res.bars[0].runs, DomainInt(3));
        assert_eq!(
            res.bars[0].segments,
            vec![part("a1", 500_000), part("Other", 400_000)]
        );

        let by_model = sh_ws_reports_stack_series(vec![day], "models".into(), 6);
        assert_eq!(by_model.keys, vec!["claude/opus"]);
    }

    #[test]
    fn chart_points_skip_empty_segments_and_label_series() {
        let part = |key: &str, micros: i64| CostPart {
            key: key.into(),
            cost_micros: DomainInt(micros),
        };
        let stacked = ShWsReportsStackedSeriesResult {
            keys: vec!["dev".into(), "Other".into()],
            bars: vec![ShWsReportsStackedBar {
                date: "2026-11-01".into(),
                runs: DomainInt(2),
                total_micros: DomainInt(1_500_000),
                segments: vec![part("dev", 1_500_000), part("Other", 0)],
            }],
            totals: vec![],
        };
        let names = HashMap::from([("dev".to_string(), "Dev".to_string())]);
        let points = sh_ws_reports_chart_points(stacked, "agents".into(), names);
        assert_eq!(
            points,
            vec![ShWsReportsChartPoint {
                date: "2026-11-01".into(),
                series_key: "dev".into(),
                series_label: "Dev".into(),
                dollars: 1.5,
                cost_micros: DomainInt(1_500_000),
            }]
        );
    }

    #[test]
    fn routing_highlights_read_api_buckets() {
        let bucket = |persona: &str, effort: &str, level: &str, reasons: &[&str], turns: i64| {
            HighlightsBucket {
                persona_id: persona.to_lowercase(),
                persona: persona.into(),
                harness: "claude-code".into(),
                model: "opus".into(),
                effort: effort.into(),
                effort_level: level.into(),
                reasons: reasons.iter().map(|r| r.to_string()).collect(),
                turns: DomainInt(turns),
                duration_ms: DomainInt(turns * 2_000),
                timed_turns: DomainInt(turns),
            }
        };
        let summary = sh_ws_reports_routing_highlights(vec![
            bucket(
                "Judy",
                "high",
                "medium",
                &["confirmation", "confirmation"],
                4,
            ),
            bucket("Iris", "low", "", &[], 2),
            bucket("Iris", "", "", &[], 1),
        ]);
        assert_eq!(summary.turns, DomainInt(7));
        assert_eq!(summary.automatic, DomainInt(4));
        assert_eq!(summary.chosen, DomainInt(2));
        assert_eq!(summary.unknown, DomainInt(1));
        assert_eq!(summary.raised, DomainInt(4));
        assert_eq!(summary.adjusted, DomainInt(4));
        assert_eq!(summary.average_ms, Some(2_000.0));
        assert_eq!(summary.personas[0].label, "Judy");
        assert_eq!(summary.personas[1].turns, DomainInt(3));
        assert_eq!(summary.reasons[0].label, "Go-ahead");
        assert_eq!(summary.reasons[0].turns, DomainInt(4));
        let efforts: Vec<&str> = summary.efforts.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(efforts, vec!["low", "high", ""]);
    }
}
