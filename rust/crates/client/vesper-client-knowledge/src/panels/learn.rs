//! Guided Learning domain logic: build stepper, outline ordering, lesson picking,
//! time budget math, approval limits, citation/markdown helpers, and lesson chart parsing.

use std::collections::HashMap;

pub const PART_MINUTES: i64 = 480;
pub const CHART_MAX_SERIES: usize = 8;
pub const CHART_MAX_CATEGORIES: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KlLearnBuildState {
    Scoping,
    OutlineReady,
    Researching,
    Authoring,
    Verifying,
    Ready,
    Stopped,
    Failed,
}

const BUILD_STEPS: [&str; 6] = [
    "scoping",
    "outline_ready",
    "researching",
    "authoring",
    "verifying",
    "ready",
];

pub fn build_step_index(state: &str) -> i64 {
    BUILD_STEPS
        .iter()
        .position(|&s| s == state)
        .map(|i| i as i64)
        .unwrap_or(-1)
}

pub fn course_building(state: &str) -> bool {
    matches!(state, "scoping" | "researching" | "authoring" | "verifying")
}

pub fn state_label(state: &str) -> String {
    match state {
        "scoping" => "Drafting outline",
        "outline_ready" => "Outline ready",
        "researching" => "Researching",
        "authoring" => "Writing",
        "verifying" => "Reviewing",
        "ready" => "Ready",
        "stopped" => "Stopped",
        "failed" => "Failed",
        other => other,
    }
    .to_string()
}

pub fn state_pill_tone(state: &str) -> &'static str {
    match state {
        "outline_ready" => "human",
        "failed" => "blocked",
        _ => "neutral",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLearnOutlineUnitOrder {
    pub title: String,
    pub lessons: Vec<String>,
}

pub fn move_lesson(
    units: &[KlLearnOutlineUnitOrder],
    key: &str,
    dir: i64,
) -> Vec<KlLearnOutlineUnitOrder> {
    let step: isize = if dir < 0 { -1 } else { 1 };
    let Some(u) = units
        .iter()
        .position(|unit| unit.lessons.iter().any(|l| l == key))
    else {
        return units.to_vec();
    };
    let Some(i) = units[u].lessons.iter().position(|l| l == key) else {
        return units.to_vec();
    };
    let mut next = units.to_vec();
    let j = i as isize + step;
    if j >= 0 && (j as usize) < next[u].lessons.len() {
        next[u].lessons.swap(i, j as usize);
        return next;
    }
    let target = u as isize + step;
    if target < 0 || (target as usize) >= next.len() {
        return units.to_vec();
    }
    let target = target as usize;
    next[u].lessons.remove(i);
    if step < 0 {
        next[target].lessons.push(key.to_string());
    } else {
        next[target].lessons.insert(0, key.to_string());
    }
    next
}

pub fn estimated_runs(known_flags_by_unit: &[Vec<bool>]) -> i64 {
    (known_flags_by_unit
        .iter()
        .filter(|unit| unit.contains(&false))
        .count()
        * 3) as i64
}

pub fn lesson_numbers(unit_lesson_keys: &[Vec<String>]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (i, unit) in unit_lesson_keys.iter().enumerate() {
        for (j, key) in unit.iter().enumerate() {
            out.insert(key.clone(), format!("{}.{}", i + 1, j + 1));
        }
    }
    out
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlLearnPickLessonItem {
    pub key: String,
    pub status: String,
    pub progress: String,
    pub has_checks: bool,
}

pub fn pick_lesson_key(
    lessons: &[KlLearnPickLessonItem],
    requested: Option<&str>,
) -> Option<String> {
    let open: Vec<&KlLearnPickLessonItem> =
        lessons.iter().filter(|l| l.status != "known").collect();
    if let Some(req) = requested
        && let Some(m) = open.iter().find(|l| l.key == req)
    {
        return Some(m.key.clone());
    }
    if let Some(unfinished) = open.iter().find(|l| l.progress == "new" && l.has_checks) {
        return Some(unfinished.key.clone());
    }
    open.first().map(|l| l.key.clone())
}

pub fn time_label(minutes: i64) -> String {
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let h = minutes as f64 / 60.0;
    let whole = minutes % 60 == 0;
    let num = if whole {
        (minutes / 60).to_string()
    } else {
        format!("{h:.1}")
    };
    let unit = if (h - 1.0).abs() < f64::EPSILON {
        "hour"
    } else {
        "hours"
    };
    format!("{num} {unit}")
}

pub fn parts_estimate(minutes: i64) -> i64 {
    if minutes > PART_MINUTES {
        ((minutes + 120) / 240).clamp(2, 6)
    } else {
        1
    }
}

pub fn time_detail(minutes: i64) -> String {
    if minutes <= 90 {
        return "A focused pass over what matters most.".to_string();
    }
    if minutes <= 240 {
        return "Room for the main ideas and some practice.".to_string();
    }
    if minutes <= PART_MINUTES {
        return "A thorough module to work through over time.".to_string();
    }
    format!(
        "Built in about {} parts. The first is built now; each next one is outlined as you near it, from how you\u{2019}re doing.",
        parts_estimate(minutes)
    )
}

pub fn hours_tenths_label(minutes: i64) -> String {
    let tenths = ((minutes as f64) / 6.0).round() as i64;
    if tenths % 10 == 0 {
        format!("{}h", tenths / 10)
    } else {
        format!("{}h", (tenths as f64) / 10.0)
    }
}

pub fn parsed_spend_limit(spend_text: &str) -> Option<f64> {
    let trimmed = spend_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val = trimmed.parse::<f64>().ok()?;
    if val.is_finite() { Some(val) } else { None }
}

pub fn approve_limits_valid(sources: i64, minutes: i64, spend_text: &str) -> bool {
    if !(5..=200).contains(&sources) || !(5..=120).contains(&minutes) {
        return false;
    }
    let trimmed = spend_text.trim();
    if trimmed.is_empty() {
        return true;
    }
    matches!(trimmed.parse::<f64>(), Ok(v) if v.is_finite() && v > 0.0)
}

pub fn citations_markdown(numbers: Option<&[i64]>) -> String {
    numbers
        .unwrap_or(&[])
        .iter()
        .map(|n| format!(" [\\[{n}\\]](#source-{n})"))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum KlLearnTutorContentBlock {
    Markdown { text: String },
    Chart { json: String },
}

// MARK: - Charts

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KlLearnChartType {
    Bar,
    Line,
    Scatter,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlLearnChartPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlLearnChartSeries {
    pub name: String,
    #[uniffi(default = [])]
    pub values: Vec<Option<f64>>,
    #[uniffi(default = [])]
    pub points: Vec<KlLearnChartPoint>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KlLearnChartSpec {
    pub chart_type: KlLearnChartType,
    #[uniffi(default = None)]
    pub title: Option<String>,
    #[uniffi(default = None)]
    pub subtitle: Option<String>,
    #[uniffi(default = None)]
    pub x_label: Option<String>,
    #[uniffi(default = None)]
    pub y_label: Option<String>,
    #[uniffi(default = None)]
    pub y_unit: Option<String>,
    #[uniffi(default = [])]
    pub categories: Vec<String>,
    pub series: Vec<KlLearnChartSeries>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum KlLearnChartParseResult {
    Spec { spec: KlLearnChartSpec },
    Error { message: String },
}

fn format_sig_figs(value: f64, sig_figs: usize) -> String {
    if value == 0.0 || !value.is_finite() {
        return "0".to_string();
    }
    let abs = value.abs();
    let mag = abs.log10().floor() as i32;
    let frac_digits = (sig_figs as i32 - 1 - mag).max(0) as usize;
    let rounded = if frac_digits == 0 {
        let factor = 10f64.powi((mag + 1 - sig_figs as i32).max(0));
        (value / factor).round() * factor
    } else {
        let factor = 10f64.powi(frac_digits as i32);
        (value * factor).round() / factor
    };
    let s = format!("{rounded:.frac_digits$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

pub fn compact_number(value: f64) -> String {
    let abs_val = value.abs();
    for (limit, suffix) in [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if abs_val >= limit {
            let scaled = value / limit;
            return format!("{}{suffix}", format_sig_figs(scaled, 3));
        }
    }
    if value == 0.0 {
        return "0".to_string();
    }
    format_sig_figs(value, 4)
}

pub fn with_unit(value: &str, unit: Option<&str>) -> String {
    let Some(unit) = unit.filter(|u| !u.is_empty()) else {
        return value.to_string();
    };
    if unit.chars().count() == 1 && "$€£¥".contains(unit) {
        if let Some(rest) = value.strip_prefix('-') {
            return format!("-{unit}{rest}");
        }
        return format!("{unit}{value}");
    }
    if unit.starts_with('%') || unit.starts_with('°') {
        return format!("{value}{unit}");
    }
    format!("{value} {unit}")
}

// MARK: - UniFFI Exports

#[uniffi::export]
pub fn kl_learn_build_step_index(state: String) -> i64 {
    build_step_index(&state)
}

#[uniffi::export]
pub fn kl_learn_course_building(state: String) -> bool {
    course_building(&state)
}

#[uniffi::export]
pub fn kl_learn_state_label(state: String) -> String {
    state_label(&state)
}

#[uniffi::export]
pub fn kl_learn_state_pill_tone(state: String) -> String {
    state_pill_tone(&state).to_string()
}

#[uniffi::export]
pub fn kl_learn_move_lesson(
    units: Vec<KlLearnOutlineUnitOrder>,
    key: String,
    dir: i64,
) -> Vec<KlLearnOutlineUnitOrder> {
    move_lesson(&units, &key, dir)
}

#[uniffi::export]
pub fn kl_learn_estimated_runs(known_flags_by_unit: Vec<Vec<bool>>) -> i64 {
    estimated_runs(&known_flags_by_unit)
}

#[uniffi::export]
pub fn kl_learn_lesson_numbers(unit_lesson_keys: Vec<Vec<String>>) -> HashMap<String, String> {
    lesson_numbers(&unit_lesson_keys)
}

#[uniffi::export]
pub fn kl_learn_pick_lesson(
    lessons: Vec<KlLearnPickLessonItem>,
    requested: Option<String>,
) -> Option<String> {
    pick_lesson_key(&lessons, requested.as_deref())
}

#[uniffi::export]
pub fn kl_learn_time_label(minutes: i64) -> String {
    time_label(minutes)
}

#[uniffi::export]
pub fn kl_learn_parts_estimate(minutes: i64) -> i64 {
    parts_estimate(minutes)
}

#[uniffi::export]
pub fn kl_learn_time_detail(minutes: i64) -> String {
    time_detail(minutes)
}

#[uniffi::export]
pub fn kl_learn_hours_tenths_label(minutes: i64) -> String {
    hours_tenths_label(minutes)
}

#[uniffi::export]
pub fn kl_learn_approve_limits_valid(sources: i64, minutes: i64, spend_text: String) -> bool {
    approve_limits_valid(sources, minutes, &spend_text)
}

#[uniffi::export]
pub fn kl_learn_citations_markdown(numbers: Option<Vec<i64>>) -> String {
    citations_markdown(numbers.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_lesson_and_time_helpers() {
        let units = vec![
            KlLearnOutlineUnitOrder {
                title: "A".into(),
                lessons: vec!["a".into(), "b".into()],
            },
            KlLearnOutlineUnitOrder {
                title: "B".into(),
                lessons: vec!["c".into()],
            },
        ];
        let down = move_lesson(&units, "b", 1);
        assert_eq!(down[0].lessons, vec!["a"]);
        assert_eq!(down[1].lessons, vec!["b", "c"]);

        assert_eq!(time_label(30), "30 min");
        assert_eq!(time_label(60), "1 hour");
        assert_eq!(time_label(90), "1.5 hours");
        assert_eq!(time_label(1200), "20 hours");
        assert_eq!(parts_estimate(1200), 5);
        assert_eq!(hours_tenths_label(30), "0.5h");
        assert_eq!(hours_tenths_label(600), "10h");
    }

    #[test]
    fn compact_number_formatting() {
        assert_eq!(compact_number(950.0), "950");
        assert_eq!(compact_number(1000.0), "1K");
        assert_eq!(compact_number(2_500_000.0), "2.5M");
    }
}
