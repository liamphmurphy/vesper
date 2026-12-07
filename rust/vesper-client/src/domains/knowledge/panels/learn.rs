//! Guided Learning domain logic: build stepper, outline ordering, lesson picking,
//! time budget math, approval limits, citation/markdown helpers, and lesson chart parsing.

use std::collections::HashMap;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PART_MINUTES: i64 = 480;
pub const CHART_MAX_SERIES: usize = 8;
pub const CHART_MAX_SCATTER_SERIES: usize = 3;
pub const CHART_MAX_CATEGORIES: usize = 60;
pub const CHART_MAX_POINTS: usize = 500;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineUnitOrder {
    pub title: String,
    pub lessons: Vec<String>,
}

pub fn move_lesson(units: &[OutlineUnitOrder], key: &str, dir: i64) -> Vec<OutlineUnitOrder> {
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickLessonItem {
    pub key: String,
    pub status: String,
    pub progress: String,
    pub has_checks: bool,
}

pub fn pick_lesson_key(lessons: &[PickLessonItem], requested: Option<&str>) -> Option<String> {
    let open: Vec<&PickLessonItem> = lessons.iter().filter(|l| l.status != "known").collect();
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

pub fn code_fence_markdown(code: &str, lang: Option<&str>) -> String {
    let mut max_run = 2usize;
    let mut current = 0usize;
    for ch in code.chars() {
        if ch == '`' {
            current += 1;
            if current > max_run {
                max_run = current;
            }
        } else {
            current = 0;
        }
    }
    let fence = "`".repeat(max_run + 1);
    let info = lang.unwrap_or("").trim();
    format!("{fence}{info}\n{code}\n{fence}")
}

pub fn svg_title(source: &str) -> Option<String> {
    let re = Regex::new(r"(?i)<title[^>]*>([^<]+)</title>").ok()?;
    let caps = re.captures(source)?;
    let text = caps.get(1)?.as_str().trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TutorContentBlock {
    Markdown { text: String },
    Chart { json: String },
}

pub fn split_tutor_markdown(markdown: &str) -> Vec<TutorContentBlock> {
    let mut result: Vec<TutorContentBlock> = Vec::new();
    let mut markdown_buffer: Vec<String> = Vec::new();
    let mut chart_buffer: Vec<String> = Vec::new();
    let mut fence_char: Option<char> = None;
    let mut fence_length = 0usize;
    let mut in_chart_fence = false;

    let flush_markdown = |buf: &mut Vec<String>, out: &mut Vec<TutorContentBlock>| {
        let joined = buf.join("\n");
        buf.clear();
        if !joined.trim().is_empty() {
            out.push(TutorContentBlock::Markdown { text: joined });
        }
    };

    for line in markdown.split('\n') {
        let trimmed = line.trim_start_matches(' ');
        if let Some(active_char) = fence_char {
            let closing_count = trimmed.chars().take_while(|&c| c == active_char).count();
            let rest = &trimmed[closing_count..];
            if closing_count >= fence_length && rest.chars().all(|c| c == ' ' || c == '\t') {
                fence_char = None;
                fence_length = 0;
                if in_chart_fence {
                    result.push(TutorContentBlock::Chart {
                        json: chart_buffer.join("\n"),
                    });
                    chart_buffer.clear();
                    in_chart_fence = false;
                } else {
                    markdown_buffer.push(line.to_string());
                }
                continue;
            }
            if in_chart_fence {
                chart_buffer.push(line.to_string());
            } else {
                markdown_buffer.push(line.to_string());
            }
            continue;
        }

        if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let count = trimmed.chars().take_while(|&c| c == first).count();
            if count >= 3 {
                let info = trimmed[count..].trim();
                let info_word = info.split_whitespace().next().unwrap_or("").to_lowercase();
                let valid_backtick_info = first != '`' || !info.contains('`');
                if valid_backtick_info {
                    fence_char = Some(first);
                    fence_length = count;
                    if info_word == "chart" {
                        flush_markdown(&mut markdown_buffer, &mut result);
                        in_chart_fence = true;
                        chart_buffer.clear();
                        continue;
                    }
                }
            }
        }
        markdown_buffer.push(line.to_string());
    }

    if in_chart_fence {
        let fence = fence_char
            .unwrap_or('`')
            .to_string()
            .repeat(fence_length.max(3));
        markdown_buffer.push(format!("{fence}chart"));
        markdown_buffer.extend(chart_buffer);
    }
    flush_markdown(&mut markdown_buffer, &mut result);
    result
}

// MARK: - Charts

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    pub values: Vec<Option<f64>>,
    pub points: Vec<ChartPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartSpec {
    #[serde(rename = "type")]
    pub chart_type: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub y_unit: Option<String>,
    pub categories: Vec<String>,
    pub series: Vec<ChartSeries>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChartParseResult {
    Spec { spec: ChartSpec },
    Error { message: String },
}

fn trimmed_text(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => {
            let f = n.as_f64()?;
            if f.is_finite() { Some(f) } else { None }
        }
        _ => None,
    }
}

fn stringify_category(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(stringify_category)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

pub fn parse_chart(code: &str) -> ChartParseResult {
    let Ok(raw) = serde_json::from_str::<Value>(code) else {
        return ChartParseResult::Error {
            message: "This chart isn't valid JSON.".to_string(),
        };
    };
    let empty_map = serde_json::Map::new();
    let r = raw.as_object().unwrap_or(&empty_map);
    let Some(raw_type) = r.get("type").and_then(Value::as_str) else {
        return ChartParseResult::Error {
            message: "A chart's type must be bar, line or scatter.".to_string(),
        };
    };
    if !matches!(raw_type, "bar" | "line" | "scatter") {
        return ChartParseResult::Error {
            message: "A chart's type must be bar, line or scatter.".to_string(),
        };
    }

    let list: Vec<&serde_json::Map<String, Value>> = match r.get("series") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_object().unwrap_or(&empty_map))
            .collect(),
        _ => Vec::new(),
    };
    let max_series = if raw_type == "scatter" {
        CHART_MAX_SCATTER_SERIES
    } else {
        CHART_MAX_SERIES
    };
    if list.is_empty() || list.len() > max_series {
        return ChartParseResult::Error {
            message: format!("A {raw_type} chart needs 1 to {max_series} series."),
        };
    }

    let categories: Vec<String> = match r.get("categories") {
        Some(Value::Array(cats)) => cats.iter().map(stringify_category).collect(),
        _ => Vec::new(),
    };
    if raw_type != "scatter" && (categories.is_empty() || categories.len() > CHART_MAX_CATEGORIES) {
        return ChartParseResult::Error {
            message: format!("A {raw_type} chart needs 1 to {CHART_MAX_CATEGORIES} categories."),
        };
    }

    let mut series = Vec::with_capacity(list.len());
    for s in &list {
        let name = trimmed_text(s.get("name")).unwrap_or_default();
        if name.is_empty() && list.len() > 1 {
            return ChartParseResult::Error {
                message: "Each series needs a name.".to_string(),
            };
        }
        if raw_type == "scatter" {
            let raw_points = s
                .get("points")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let points: Vec<ChartPoint> = raw_points
                .iter()
                .filter_map(|item| {
                    let pair = item.as_array()?;
                    if pair.len() != 2 {
                        return None;
                    }
                    let x = finite_number(Some(&pair[0]))?;
                    let y = finite_number(Some(&pair[1]))?;
                    Some(ChartPoint { x, y })
                })
                .collect();
            if points.is_empty() || points.len() > CHART_MAX_POINTS {
                return ChartParseResult::Error {
                    message: format!("Each series needs 1 to {CHART_MAX_POINTS} points."),
                };
            }
            series.push(ChartSeries {
                name,
                values: Vec::new(),
                points,
            });
        } else {
            let raw_values = s
                .get("values")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let values: Vec<Option<f64>> =
                raw_values.iter().map(|v| finite_number(Some(v))).collect();
            if values.len() != categories.len() || values.iter().all(Option::is_none) {
                return ChartParseResult::Error {
                    message: format!("Series \"{name}\" needs one value per category."),
                };
            }
            series.push(ChartSeries {
                name,
                values,
                points: Vec::new(),
            });
        }
    }

    let x_obj = r.get("x").and_then(Value::as_object).unwrap_or(&empty_map);
    let y_obj = r.get("y").and_then(Value::as_object).unwrap_or(&empty_map);

    ChartParseResult::Spec {
        spec: ChartSpec {
            chart_type: raw_type.to_string(),
            title: trimmed_text(r.get("title")),
            subtitle: trimmed_text(r.get("subtitle")),
            x_label: trimmed_text(x_obj.get("label")),
            y_label: trimmed_text(y_obj.get("label")),
            y_unit: trimmed_text(y_obj.get("unit")),
            categories,
            series,
        },
    }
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

pub fn format_chart_value(value: f64, unit: Option<&str>) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    let neg = rounded < 0.0;
    let abs = rounded.abs();
    let raw = format!("{abs:.2}");
    let (int_part, frac_part) = raw.split_once('.').unwrap_or((&raw, ""));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let int_grouped: String = grouped.chars().rev().collect();
    let trimmed_frac = frac_part.trim_end_matches('0');
    let num = if trimmed_frac.is_empty() {
        format!("{}{int_grouped}", if neg { "-" } else { "" })
    } else {
        format!("{}{int_grouped}.{trimmed_frac}", if neg { "-" } else { "" })
    };
    with_unit(&num, unit)
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
struct StateInput {
    state: String,
}

#[derive(Debug, Deserialize)]
struct MoveLessonInput {
    units: Vec<OutlineUnitOrder>,
    key: String,
    dir: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EstimatedRunsInput {
    known_flags_by_unit: Vec<Vec<bool>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LessonNumbersInput {
    unit_lesson_keys: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct PickLessonInput {
    lessons: Vec<PickLessonItem>,
    #[serde(default)]
    requested: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MinutesInput {
    minutes: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpendTextInput {
    spend_text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApproveLimitsInput {
    sources: i64,
    minutes: i64,
    spend_text: String,
}

#[derive(Debug, Deserialize)]
struct CitationsInput {
    numbers: Option<Vec<i64>>,
}

#[derive(Debug, Deserialize)]
struct CodeFenceInput {
    code: String,
    #[serde(default)]
    lang: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TextInput {
    text: String,
}

#[derive(Debug, Deserialize)]
struct ValueInput {
    value: f64,
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WithUnitInput {
    value: String,
    #[serde(default)]
    unit: Option<String>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "learn.build_step_index" => {
            let input: StateInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "index": build_step_index(&input.state) }))
                .map_err(|e| e.to_string())
        }
        "learn.course_building" => {
            let input: StateInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "result": course_building(&input.state) }))
                .map_err(|e| e.to_string())
        }
        "learn.state_label" => {
            let input: StateInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "label": state_label(&input.state) }))
                .map_err(|e| e.to_string())
        }
        "learn.state_pill_tone" => {
            let input: StateInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "tone": state_pill_tone(&input.state) }))
                .map_err(|e| e.to_string())
        }
        "learn.move_lesson" => {
            let input: MoveLessonInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&move_lesson(&input.units, &input.key, input.dir))
                .map_err(|e| e.to_string())
        }
        "learn.estimated_runs" => {
            let input: EstimatedRunsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(
                &serde_json::json!({ "runs": estimated_runs(&input.known_flags_by_unit) }),
            )
            .map_err(|e| e.to_string())
        }
        "learn.lesson_numbers" => {
            let input: LessonNumbersInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&lesson_numbers(&input.unit_lesson_keys))
                .map_err(|e| e.to_string())
        }
        "learn.pick_lesson" => {
            let input: PickLessonInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "key": pick_lesson_key(&input.lessons, input.requested.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "learn.time_label" => {
            let input: MinutesInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "label": time_label(input.minutes) }))
                .map_err(|e| e.to_string())
        }
        "learn.parts_estimate" => {
            let input: MinutesInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "parts": parts_estimate(input.minutes) }))
                .map_err(|e| e.to_string())
        }
        "learn.time_detail" => {
            let input: MinutesInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "detail": time_detail(input.minutes) }))
                .map_err(|e| e.to_string())
        }
        "learn.hours_tenths_label" => {
            let input: MinutesInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(
                &serde_json::json!({ "label": hours_tenths_label(input.minutes) }),
            )
            .map_err(|e| e.to_string())
        }
        "learn.parsed_spend_limit" => {
            let input: SpendTextInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(
                &serde_json::json!({ "value": parsed_spend_limit(&input.spend_text) }),
            )
            .map_err(|e| e.to_string())
        }
        "learn.approve_limits_valid" => {
            let input: ApproveLimitsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "result": approve_limits_valid(input.sources, input.minutes, &input.spend_text)
            }))
            .map_err(|e| e.to_string())
        }
        "learn.citations_markdown" => {
            let input: CitationsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "markdown": citations_markdown(input.numbers.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "learn.code_fence_markdown" => {
            let input: CodeFenceInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "markdown": code_fence_markdown(&input.code, input.lang.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "learn.svg_title" => {
            let input: TextInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "title": svg_title(&input.text) }))
                .map_err(|e| e.to_string())
        }
        "learn.split_tutor_markdown" => {
            let input: TextInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&split_tutor_markdown(&input.text)).map_err(|e| e.to_string())
        }
        "learn.parse_chart" => {
            let input: TextInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&parse_chart(&input.text)).map_err(|e| e.to_string())
        }
        "learn.compact_number" => {
            let input: ValueInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "text": compact_number(input.value) }))
                .map_err(|e| e.to_string())
        }
        "learn.with_unit" => {
            let input: WithUnitInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "text": with_unit(&input.value, input.unit.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "learn.format_chart_value" => {
            let input: ValueInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "text": format_chart_value(input.value, input.unit.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown learn op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_lesson_and_time_helpers() {
        let units = vec![
            OutlineUnitOrder {
                title: "A".into(),
                lessons: vec!["a".into(), "b".into()],
            },
            OutlineUnitOrder {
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
    fn chart_parsing_and_number_formatting() {
        let line = r#"{"type":"line","title":"Dead tuples","x":{"label":"Day"},"y":{"label":"Count","unit":"%"},"categories":["Mon","Tue","Wed"],"series":[{"name":"Tuples","values":[10,null,25]}]}"#;
        match parse_chart(line) {
            ChartParseResult::Spec { spec } => {
                assert_eq!(spec.chart_type, "line");
                assert_eq!(spec.y_unit.as_deref(), Some("%"));
                assert_eq!(spec.series[0].values, vec![Some(10.0), None, Some(25.0)]);
            }
            ChartParseResult::Error { message } => panic!("unexpected error: {message}"),
        }
        // Booleans must not coerce to numbers
        assert_eq!(
            parse_chart(
                r#"{"type":"bar","categories":["A"],"series":[{"name":"S","values":[true]}]}"#
            ),
            ChartParseResult::Error {
                message: "Series \"S\" needs one value per category.".into()
            }
        );
        assert_eq!(compact_number(950.0), "950");
        assert_eq!(compact_number(1000.0), "1K");
        assert_eq!(compact_number(2_500_000.0), "2.5M");
        assert_eq!(format_chart_value(1234.5, Some("$")), "$1,234.5");
    }
}
