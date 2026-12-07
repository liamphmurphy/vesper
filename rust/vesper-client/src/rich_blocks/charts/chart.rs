//! `chart`: bar, stacked-bar, line, area, stacked-area, scatter, histogram, heatmap,
//! calendar-heatmap, radar, sparkline, waterfall, and sankey charts.

use std::collections::HashMap;

use serde_json::Value;

use super::json::{self, Object};
use crate::rich_blocks::RbError;

const MAX_SERIES: usize = 8;
const MAX_SCATTER_SERIES: usize = 3;
const MAX_CATEGORIES: usize = 60;
const MAX_POINTS: usize = 500;
const MAX_HISTOGRAM_VALUES: usize = 2000;
const MAX_HEATMAP_AXIS: usize = 32;
const MAX_CALENDAR_DAYS: usize = 400;
const MAX_SANKEY_NODES: usize = 40;
const MAX_SANKEY_LINKS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbChartType {
    Bar,
    StackedBar,
    Line,
    Area,
    StackedArea,
    Scatter,
    Histogram,
    Heatmap,
    CalendarHeatmap,
    Radar,
    Sparkline,
    Waterfall,
    Sankey,
}

impl RbChartType {
    fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "bar" => Some(Self::Bar),
            "stacked-bar" => Some(Self::StackedBar),
            "line" => Some(Self::Line),
            "area" => Some(Self::Area),
            "stacked-area" => Some(Self::StackedArea),
            "scatter" => Some(Self::Scatter),
            "histogram" => Some(Self::Histogram),
            "heatmap" => Some(Self::Heatmap),
            "calendar-heatmap" => Some(Self::CalendarHeatmap),
            "radar" => Some(Self::Radar),
            "sparkline" => Some(Self::Sparkline),
            "waterfall" => Some(Self::Waterfall),
            "sankey" => Some(Self::Sankey),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::StackedBar => "stacked-bar",
            Self::Line => "line",
            Self::Area => "area",
            Self::StackedArea => "stacked-area",
            Self::Scatter => "scatter",
            Self::Histogram => "histogram",
            Self::Heatmap => "heatmap",
            Self::CalendarHeatmap => "calendar-heatmap",
            Self::Radar => "radar",
            Self::Sparkline => "sparkline",
            Self::Waterfall => "waterfall",
            Self::Sankey => "sankey",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbChartWaterfallKind {
    Start,
    Delta,
    Total,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartWaterfallItem {
    pub id: u32,
    pub label: String,
    pub value: f64,
    pub kind: RbChartWaterfallKind,
    pub start_y: f64,
    pub end_y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbChartSankeyNode {
    pub id: String,
    pub label: String,
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartSankeyLink {
    pub from: String,
    pub to: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartSankeyData {
    pub nodes: Vec<RbChartSankeyNode>,
    pub links: Vec<RbChartSankeyLink>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartSeries {
    pub name: String,
    pub values: Vec<Option<f64>>,
    pub points: Vec<RbChartPoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct RbChartAxis {
    pub label: Option<String>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartHistogramBin {
    pub lower: f64,
    pub upper: f64,
    pub count: u32,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartHeatmapData {
    pub x_labels: Vec<String>,
    pub y_labels: Vec<String>,
    pub matrix: Vec<Vec<Option<f64>>>,
    pub min_value: f64,
    pub max_value: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartCalendarDay {
    pub date: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbChartSpec {
    pub chart_type: RbChartType,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub x: RbChartAxis,
    pub y: RbChartAxis,
    pub categories: Vec<String>,
    pub series: Vec<RbChartSeries>,
    pub histogram_bins: Vec<RbChartHistogramBin>,
    pub heatmap: Option<RbChartHeatmapData>,
    pub calendar_days: Vec<RbChartCalendarDay>,
    pub radar_max: Option<f64>,
    pub sparkline_values: Vec<f64>,
    pub sparkline_delta: Option<String>,
    pub sparkline_tone: Option<String>,
    pub waterfall_items: Vec<RbChartWaterfallItem>,
    pub sankey: Option<RbChartSankeyData>,
}

impl RbChartSpec {
    fn base(
        chart_type: RbChartType,
        title: Option<String>,
        subtitle: Option<String>,
        x: RbChartAxis,
        y: RbChartAxis,
    ) -> Self {
        Self {
            chart_type,
            title,
            subtitle,
            x,
            y,
            categories: Vec::new(),
            series: Vec::new(),
            histogram_bins: Vec::new(),
            heatmap: None,
            calendar_days: Vec::new(),
            radar_max: None,
            sparkline_values: Vec::new(),
            sparkline_delta: None,
            sparkline_tone: None,
            waterfall_items: Vec::new(),
            sankey: None,
        }
    }
}

#[uniffi::export]
pub fn parse_rb_chart(source: String) -> Result<RbChartSpec, RbError> {
    let root: Value = serde_json::from_str(&source)
        .map_err(|_| RbError::invalid("This chart isn't valid JSON."))?;
    let empty = Object::new();
    let obj = root.as_object().unwrap_or(&empty);

    let raw_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| json::trim(s).to_lowercase().replace('_', "-"))
        .unwrap_or_default();

    let Some(chart_type) = RbChartType::from_raw(&raw_type) else {
        return Err(RbError::invalid(
            "Unsupported chart type. Expected bar, stacked-bar, line, area, stacked-area, scatter, histogram, heatmap, calendar-heatmap, radar, sparkline, waterfall or sankey.",
        ));
    };

    let title = json::trimmed_string(obj.get("title"));
    let subtitle = json::trimmed_string(obj.get("subtitle"));
    let x_obj = obj.get("x").and_then(|v| v.as_object());
    let y_obj = obj.get("y").and_then(|v| v.as_object());
    let x_axis = RbChartAxis {
        label: x_obj.and_then(|o| json::trimmed_string(o.get("label"))),
        unit: x_obj.and_then(|o| json::trimmed_string(o.get("unit"))),
    };
    let y_axis = RbChartAxis {
        label: y_obj.and_then(|o| json::trimmed_string(o.get("label"))),
        unit: y_obj.and_then(|o| json::trimmed_string(o.get("unit"))),
    };

    match chart_type {
        RbChartType::Histogram => parse_histogram(obj, title, subtitle, x_axis, y_axis),
        RbChartType::Heatmap => parse_heatmap(obj, title, subtitle, x_axis, y_axis),
        RbChartType::CalendarHeatmap => {
            parse_calendar_heatmap(obj, title, subtitle, x_axis, y_axis)
        }
        RbChartType::Sparkline => parse_sparkline(obj, title, subtitle, x_axis, y_axis),
        RbChartType::Waterfall => parse_waterfall(obj, title, subtitle, x_axis, y_axis),
        RbChartType::Sankey => parse_sankey(obj, title, subtitle, x_axis, y_axis),
        RbChartType::Bar
        | RbChartType::StackedBar
        | RbChartType::Line
        | RbChartType::Area
        | RbChartType::StackedArea
        | RbChartType::Scatter
        | RbChartType::Radar => {
            parse_series_chart(chart_type, obj, title, subtitle, x_axis, y_axis)
        }
    }
}

fn parse_series_chart(
    chart_type: RbChartType,
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let empty = Object::new();
    let raw_series: Vec<&Object> = obj
        .get("series")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|item| item.as_object().unwrap_or(&empty))
                .collect()
        })
        .unwrap_or_default();

    let max_series = if chart_type == RbChartType::Scatter {
        MAX_SCATTER_SERIES
    } else {
        MAX_SERIES
    };
    if raw_series.is_empty() || raw_series.len() > max_series {
        return Err(RbError::invalid(format!(
            "A {} chart needs 1 to {max_series} series.",
            chart_type.as_str()
        )));
    }

    let categories: Vec<String> = obj
        .get("categories")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(json::stringify_json).collect())
        .unwrap_or_default();

    if chart_type == RbChartType::Radar && (categories.len() < 3 || categories.len() > 12) {
        return Err(RbError::invalid("A radar chart needs 3 to 12 categories."));
    } else if chart_type != RbChartType::Scatter
        && (categories.is_empty() || categories.len() > MAX_CATEGORIES)
    {
        return Err(RbError::invalid(format!(
            "A {} chart needs 1 to {MAX_CATEGORIES} categories.",
            chart_type.as_str()
        )));
    }

    let mut parsed_series = Vec::with_capacity(raw_series.len());
    for entry in &raw_series {
        let name = json::trimmed_string(entry.get("name")).unwrap_or_default();
        if name.is_empty() && raw_series.len() > 1 {
            return Err(RbError::invalid("Each series needs a name."));
        }

        if chart_type == RbChartType::Scatter {
            let mut points = Vec::new();
            if let Some(raw_points) = entry.get("points").and_then(|v| v.as_array()) {
                for p in raw_points {
                    if let Some(pair) = p.as_array()
                        && pair.len() == 2
                        && let (Some(px), Some(py)) =
                            (json::double(Some(&pair[0])), json::double(Some(&pair[1])))
                    {
                        points.push(RbChartPoint { x: px, y: py });
                    }
                }
            }
            if points.is_empty() || points.len() > MAX_POINTS {
                return Err(RbError::invalid(format!(
                    "Each series needs 1 to {MAX_POINTS} points."
                )));
            }
            parsed_series.push(RbChartSeries {
                name,
                values: Vec::new(),
                points,
            });
        } else {
            let values: Vec<Option<f64>> = entry
                .get("values")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().map(|v| json::double(Some(v))).collect())
                .unwrap_or_default();
            if values.len() != categories.len() || values.iter().all(|v| v.is_none()) {
                return Err(RbError::invalid(format!(
                    "Series \"{name}\" needs one value per category."
                )));
            }
            parsed_series.push(RbChartSeries {
                name,
                values,
                points: Vec::new(),
            });
        }
    }

    let mut spec = RbChartSpec::base(chart_type, title, subtitle, x_axis, y_axis);
    spec.categories = categories;
    spec.series = parsed_series;
    spec.radar_max = json::double(obj.get("max"));
    Ok(spec)
}

fn extract_numeric_values(obj: &Object) -> Vec<f64> {
    if let Some(arr) = obj.get("values").and_then(|v| v.as_array()) {
        return arr.iter().filter_map(|v| json::double(Some(v))).collect();
    }
    if let Some(arr) = obj
        .get("series")
        .and_then(|v| v.as_array())
        .and_then(|s| s.first())
        .and_then(|v| v.as_object())
        .and_then(|o| o.get("values"))
        .and_then(|v| v.as_array())
    {
        return arr.iter().filter_map(|v| json::double(Some(v))).collect();
    }
    Vec::new()
}

fn parse_histogram(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let raw_vals = extract_numeric_values(obj);
    if raw_vals.is_empty() || raw_vals.len() > MAX_HISTOGRAM_VALUES {
        return Err(RbError::invalid(format!(
            "A histogram needs 1 to {MAX_HISTOGRAM_VALUES} numeric values."
        )));
    }
    let requested_bins = if let Some(b) = json::double(obj.get("bins")) {
        b.round().clamp(2.0, 30.0) as usize
    } else {
        ((raw_vals.len() as f64).sqrt().ceil() as usize).clamp(3, 16)
    };
    let lo = raw_vals.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = raw_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let bins = compute_histogram_bins(&raw_vals, requested_bins, lo, hi);

    let mut spec = RbChartSpec::base(RbChartType::Histogram, title, subtitle, x_axis, y_axis);
    spec.histogram_bins = bins;
    Ok(spec)
}

fn compute_histogram_bins(
    values: &[f64],
    bin_count: usize,
    min_val: f64,
    max_val: f64,
) -> Vec<RbChartHistogramBin> {
    if values.is_empty() {
        return Vec::new();
    }
    if min_val == max_val {
        return vec![RbChartHistogramBin {
            lower: min_val,
            upper: max_val,
            count: values.len() as u32,
            label: json::compact_number(min_val),
        }];
    }
    let count = bin_count.max(2);
    let width = (max_val - min_val) / (count as f64);
    let mut counts = vec![0u32; count];
    for &v in values {
        let position = ((v - min_val) / width).floor();
        let idx = if position.is_nan() {
            if v > min_val { count - 1 } else { 0 }
        } else {
            position.clamp(0.0, (count - 1) as f64) as usize
        };
        counts[idx] += 1;
    }
    (0..count)
        .map(|i| {
            let lo = min_val + (i as f64) * width;
            let hi = min_val + ((i + 1) as f64) * width;
            RbChartHistogramBin {
                lower: lo,
                upper: hi,
                count: counts[i],
                label: format!("{}–{}", json::compact_number(lo), json::compact_number(hi)),
            }
        })
        .collect()
}

fn parse_heatmap(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let string_array = |keys: [&str; 3]| -> Vec<String> {
        for key in keys {
            if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
                return arr.iter().map(json::stringify_json).collect();
            }
        }
        Vec::new()
    };
    let x_labels = string_array(["xLabels", "x_labels", "columns"]);
    let y_labels = string_array(["yLabels", "y_labels", "rows"]);
    if x_labels.is_empty()
        || x_labels.len() > MAX_HEATMAP_AXIS
        || y_labels.is_empty()
        || y_labels.len() > MAX_HEATMAP_AXIS
    {
        return Err(RbError::invalid(format!(
            "A heatmap needs 1 to {MAX_HEATMAP_AXIS} xLabels and yLabels."
        )));
    }
    let Some(raw_rows) = obj.get("matrix").and_then(|v| v.as_array()) else {
        return Err(RbError::invalid(
            "A heatmap matrix must have one row per yLabel.",
        ));
    };
    if raw_rows.len() != y_labels.len() {
        return Err(RbError::invalid(
            "A heatmap matrix must have one row per yLabel.",
        ));
    }

    let mut matrix = Vec::with_capacity(raw_rows.len());
    let mut min_val = f64::INFINITY;
    let mut max_val = f64::NEG_INFINITY;
    let mut found_num = false;
    for raw_row in raw_rows {
        let Some(cells) = raw_row.as_array() else {
            return Err(RbError::invalid(
                "Each heatmap row needs one value per xLabel.",
            ));
        };
        if cells.len() != x_labels.len() {
            return Err(RbError::invalid(
                "Each heatmap row needs one value per xLabel.",
            ));
        }
        let mut parsed_row = Vec::with_capacity(cells.len());
        for cell in cells {
            let v = json::double(Some(cell));
            if let Some(n) = v {
                found_num = true;
                min_val = min_val.min(n);
                max_val = max_val.max(n);
            }
            parsed_row.push(v);
        }
        matrix.push(parsed_row);
    }

    if !found_num {
        return Err(RbError::invalid(
            "A heatmap needs at least one numeric cell.",
        ));
    }

    let mut spec = RbChartSpec::base(RbChartType::Heatmap, title, subtitle, x_axis, y_axis);
    spec.heatmap = Some(RbChartHeatmapData {
        x_labels,
        y_labels,
        matrix,
        min_value: min_val,
        max_value: max_val,
    });
    Ok(spec)
}

fn parse_calendar_heatmap(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let Some(raw_days) = obj.get("days").and_then(|v| v.as_array()) else {
        return Err(RbError::invalid(format!(
            "A calendar-heatmap needs 1 to {MAX_CALENDAR_DAYS} day entries."
        )));
    };
    if raw_days.is_empty() || raw_days.len() > MAX_CALENDAR_DAYS {
        return Err(RbError::invalid(format!(
            "A calendar-heatmap needs 1 to {MAX_CALENDAR_DAYS} day entries."
        )));
    }
    let mut days = Vec::with_capacity(raw_days.len());
    for raw in raw_days {
        let d = raw.as_object();
        let Some(date) = d
            .and_then(|o| json::trimmed_string(o.get("date")))
            .filter(|s| s.chars().count() >= 10)
        else {
            return Err(RbError::invalid(
                "Each calendar-heatmap day needs a YYYY-MM-DD date and numeric value.",
            ));
        };
        let Some(val) = d.and_then(|o| json::double(o.get("value"))) else {
            return Err(RbError::invalid(
                "Each calendar-heatmap day needs a YYYY-MM-DD date and numeric value.",
            ));
        };
        days.push(RbChartCalendarDay {
            date: date.chars().take(10).collect(),
            value: val,
        });
    }
    days.sort_by(|a, b| a.date.cmp(&b.date));

    let mut spec = RbChartSpec::base(
        RbChartType::CalendarHeatmap,
        title,
        subtitle,
        x_axis,
        y_axis,
    );
    spec.calendar_days = days;
    Ok(spec)
}

fn parse_sparkline(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let vals = extract_numeric_values(obj);
    if vals.len() < 2 || vals.len() > MAX_POINTS {
        return Err(RbError::invalid(format!(
            "A sparkline needs 2 to {MAX_POINTS} numeric values."
        )));
    }
    let mut spec = RbChartSpec::base(RbChartType::Sparkline, title, subtitle, x_axis, y_axis);
    spec.sparkline_values = vals;
    spec.sparkline_delta = json::trimmed_string(obj.get("delta"));
    spec.sparkline_tone = json::trimmed_string(obj.get("tone"));
    Ok(spec)
}

fn parse_waterfall(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let Some(raw_items) = obj.get("items").and_then(|v| v.as_array()) else {
        return Err(RbError::invalid(format!(
            "A waterfall chart needs 1 to {MAX_CATEGORIES} items."
        )));
    };
    if raw_items.is_empty() || raw_items.len() > MAX_CATEGORIES {
        return Err(RbError::invalid(format!(
            "A waterfall chart needs 1 to {MAX_CATEGORIES} items."
        )));
    }
    let mut running = 0.0;
    let mut items = Vec::with_capacity(raw_items.len());
    for (idx, raw) in raw_items.iter().enumerate() {
        let entry = raw.as_object();
        let label = entry
            .and_then(|e| json::trimmed_string(e.get("label")))
            .unwrap_or_else(|| format!("Step {}", idx + 1));
        let raw_kind = entry
            .and_then(|e| json::trimmed_string(e.get("kind")))
            .unwrap_or_else(|| if idx == 0 { "start" } else { "delta" }.to_string())
            .to_lowercase();
        let kind = match raw_kind.as_str() {
            "start" => RbChartWaterfallKind::Start,
            "total" => RbChartWaterfallKind::Total,
            _ => RbChartWaterfallKind::Delta,
        };
        let val = entry.and_then(|e| json::double(e.get("value")));
        match kind {
            RbChartWaterfallKind::Start => {
                let v = val.unwrap_or(0.0);
                running = v;
                items.push(RbChartWaterfallItem {
                    id: idx as u32,
                    label,
                    value: v,
                    kind: RbChartWaterfallKind::Start,
                    start_y: 0.0,
                    end_y: v,
                });
            }
            RbChartWaterfallKind::Total => {
                let v = val.unwrap_or(running);
                running = v;
                items.push(RbChartWaterfallItem {
                    id: idx as u32,
                    label,
                    value: v,
                    kind: RbChartWaterfallKind::Total,
                    start_y: 0.0,
                    end_y: v,
                });
            }
            RbChartWaterfallKind::Delta => {
                let Some(v) = val else {
                    return Err(RbError::invalid(format!(
                        "Waterfall item \u{201c}{label}\u{201d} needs a numeric value."
                    )));
                };
                let start_y = running;
                running += v;
                items.push(RbChartWaterfallItem {
                    id: idx as u32,
                    label,
                    value: v,
                    kind: RbChartWaterfallKind::Delta,
                    start_y,
                    end_y: running,
                });
            }
        }
    }
    let mut spec = RbChartSpec::base(RbChartType::Waterfall, title, subtitle, x_axis, y_axis);
    spec.waterfall_items = items;
    Ok(spec)
}

fn parse_sankey(
    obj: &Object,
    title: Option<String>,
    subtitle: Option<String>,
    x_axis: RbChartAxis,
    y_axis: RbChartAxis,
) -> Result<RbChartSpec, RbError> {
    let Some(raw_links) = obj.get("links").and_then(|v| v.as_array()) else {
        return Err(RbError::invalid(
            "A sankey chart needs at least one link with from, to, and positive value.",
        ));
    };
    if raw_links.is_empty() {
        return Err(RbError::invalid(
            "A sankey chart needs at least one link with from, to, and positive value.",
        ));
    }

    let mut node_map: HashMap<String, RbChartSankeyNode> = HashMap::new();
    let mut node_order: Vec<String> = Vec::new();
    if let Some(raw_nodes) = obj.get("nodes").and_then(|v| v.as_array()) {
        for raw in raw_nodes.iter().take(MAX_SANKEY_NODES) {
            let Some(n) = raw.as_object() else { continue };
            let Some(id) = json::trimmed_string(n.get("id")) else {
                continue;
            };
            let label = json::trimmed_string(n.get("label")).unwrap_or_else(|| id.clone());
            let group = json::trimmed_string(n.get("group"));
            node_map.insert(
                id.clone(),
                RbChartSankeyNode {
                    id: id.clone(),
                    label,
                    group,
                },
            );
            node_order.push(id);
        }
    }

    let mut links = Vec::new();
    for raw in raw_links.iter().take(MAX_SANKEY_LINKS) {
        let Some(l) = raw.as_object() else { continue };
        let Some(from) = json::trimmed_string(l.get("from").or_else(|| l.get("source"))) else {
            continue;
        };
        let Some(to) = json::trimmed_string(l.get("to").or_else(|| l.get("target"))) else {
            continue;
        };
        if from == to {
            continue;
        }
        let Some(val) = json::double(l.get("value")).filter(|&v| v > 0.0) else {
            continue;
        };
        if !node_map.contains_key(&from) {
            node_map.insert(
                from.clone(),
                RbChartSankeyNode {
                    id: from.clone(),
                    label: from.clone(),
                    group: None,
                },
            );
            node_order.push(from.clone());
        }
        if !node_map.contains_key(&to) {
            node_map.insert(
                to.clone(),
                RbChartSankeyNode {
                    id: to.clone(),
                    label: to.clone(),
                    group: None,
                },
            );
            node_order.push(to.clone());
        }
        links.push(RbChartSankeyLink {
            from,
            to,
            value: val,
        });
    }

    if links.is_empty() {
        return Err(RbError::invalid(
            "Sankey links need valid from, to, and positive value.",
        ));
    }
    let nodes = node_order
        .iter()
        .filter_map(|id| node_map.get(id).cloned())
        .collect();

    let mut spec = RbChartSpec::base(RbChartType::Sankey, title, subtitle, x_axis, y_axis);
    spec.sankey = Some(RbChartSankeyData { nodes, links });
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart(code: &str) -> Result<RbChartSpec, String> {
        parse_rb_chart(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_bar_stacked_bar_line_area_stacked_area() {
        let bar = chart(
            r#"{"type":"BAR","title":" Sales ","subtitle":" Q1 ","x":{"label":"Month"},"y":{"label":"Rev","unit":"$"},"categories":["Jan",2],"series":[{"values":[10,20]}]}"#,
        )
        .unwrap();
        assert_eq!(bar.chart_type, RbChartType::Bar);
        assert_eq!(bar.title.as_deref(), Some("Sales"));
        assert_eq!(bar.subtitle.as_deref(), Some("Q1"));
        assert_eq!(bar.x.label.as_deref(), Some("Month"));
        assert_eq!(bar.y.unit.as_deref(), Some("$"));
        assert_eq!(bar.categories, ["Jan", "2"]);
        assert_eq!(bar.series[0].name, "");
        assert_eq!(bar.series[0].values, [Some(10.0), Some(20.0)]);

        let stacked = chart(
            r#"{"type":"stacked_bar","categories":["Q1","Q2"],"series":[{"name":"A","values":[10,20]},{"name":"B","values":[5,15]}]}"#,
        )
        .unwrap();
        assert_eq!(stacked.chart_type, RbChartType::StackedBar);
        assert_eq!(stacked.series.len(), 2);

        let line = chart(
            r#"{"type":"line","categories":["Jan","Feb","Mar"],"series":[{"name":"Uptime","values":[99.9,null,99.5]}]}"#,
        )
        .unwrap();
        assert_eq!(line.chart_type, RbChartType::Line);
        assert_eq!(line.series[0].values, [Some(99.9), None, Some(99.5)]);

        let area = chart(
            r#"{"type":"area","categories":["Mon","Tue"],"series":[{"name":"CPU","values":[30,45]}]}"#,
        )
        .unwrap();
        assert_eq!(area.chart_type, RbChartType::Area);

        let stacked_area = chart(
            r#"{"type":"stacked-area","categories":["Mon","Tue"],"series":[{"name":"In","values":[1,2]},{"name":"Out","values":[3,4]}]}"#,
        )
        .unwrap();
        assert_eq!(stacked_area.chart_type, RbChartType::StackedArea);
    }

    #[test]
    fn parses_scatter_and_radar() {
        let scatter = chart(
            r#"{"type":"scatter","series":[{"name":"Fast","points":[[1000,0.25],[2500,0.5],["bad",1],[1]]},{"name":"Deep","points":[[1000,1.5]]}]}"#,
        )
        .unwrap();
        assert_eq!(scatter.chart_type, RbChartType::Scatter);
        assert_eq!(scatter.series.len(), 2);
        assert_eq!(
            scatter.series[0].points,
            [
                RbChartPoint { x: 1000.0, y: 0.25 },
                RbChartPoint { x: 2500.0, y: 0.5 }
            ]
        );

        let radar = chart(
            r#"{"type":"radar","categories":["Speed","Cost","Quality","Safety"],"series":[{"name":"Model A","values":[8,7,9,9]}],"max":10}"#,
        )
        .unwrap();
        assert_eq!(radar.chart_type, RbChartType::Radar);
        assert_eq!(radar.radar_max, Some(10.0));
    }

    #[test]
    fn parses_histogram_and_extreme_ranges() {
        let hist = chart(
            r#"{"type":"histogram","title":"Latency","values":[10,12,15,20,25,30,40,42,45,50],"bins":4}"#,
        )
        .unwrap();
        assert_eq!(hist.chart_type, RbChartType::Histogram);
        assert_eq!(hist.histogram_bins.len(), 4);
        assert_eq!(hist.histogram_bins.iter().map(|b| b.count).sum::<u32>(), 10);
        assert_eq!(hist.histogram_bins[0].label, "10–20");

        let from_series = chart(r#"{"type":"histogram","series":[{"values":[5,5,5]}]}"#).unwrap();
        assert_eq!(from_series.histogram_bins.len(), 1);
        assert_eq!(from_series.histogram_bins[0].count, 3);
        assert_eq!(from_series.histogram_bins[0].label, "5");

        let high = chart(r#"{"type":"histogram","values":[1,2,3,4],"bins":1e19}"#).unwrap();
        assert_eq!(high.histogram_bins.len(), 30);

        let low = chart(r#"{"type":"histogram","values":[1,2,3,4],"bins":-1e19}"#).unwrap();
        assert_eq!(low.histogram_bins.len(), 2);

        let overflow =
            chart(r#"{"type":"histogram","values":[-1.7e308,0,1.7e308],"bins":4}"#).unwrap();
        assert_eq!(overflow.histogram_bins.len(), 4);
        assert_eq!(
            overflow.histogram_bins.iter().map(|b| b.count).sum::<u32>(),
            3
        );
    }

    #[test]
    fn parses_heatmap_calendar_and_sparkline() {
        let hm = chart(
            r#"{"type":"heatmap","columns":["Mon","Tue"],"rows":["AM","PM"],"matrix":[[1,4],[2,null]]}"#,
        )
        .unwrap();
        let data = hm.heatmap.unwrap();
        assert_eq!(data.x_labels, ["Mon", "Tue"]);
        assert_eq!(data.y_labels, ["AM", "PM"]);
        assert_eq!(data.min_value, 1.0);
        assert_eq!(data.max_value, 4.0);
        assert_eq!(data.matrix[1], [Some(2.0), None]);

        let cal = chart(
            r#"{"type":"calendar_heatmap","days":[{"date":"2026-11-02T12:00:00Z","value":5},{"date":"2026-11-01","value":2}]}"#,
        )
        .unwrap();
        assert_eq!(cal.calendar_days[0].date, "2026-11-01");
        assert_eq!(cal.calendar_days[1].date, "2026-11-02");

        let spark = chart(
            r#"{"type":"sparkline","values":[0.4,0.3,0.2,0.1],"delta":"-75%","tone":"positive"}"#,
        )
        .unwrap();
        assert_eq!(spark.sparkline_values, [0.4, 0.3, 0.2, 0.1]);
        assert_eq!(spark.sparkline_delta.as_deref(), Some("-75%"));
        assert_eq!(spark.sparkline_tone.as_deref(), Some("positive"));
    }

    #[test]
    fn parses_waterfall_and_sankey() {
        let wf = chart(
            r#"{"type":"waterfall","items":[{"label":"Start","value":1000},{"label":"Rent","value":-400},{"label":"Bonus","value":250,"kind":"delta"},{"label":"End","kind":"total"}]}"#,
        )
        .unwrap();
        assert_eq!(wf.waterfall_items.len(), 4);
        assert_eq!(wf.waterfall_items[0].kind, RbChartWaterfallKind::Start);
        assert_eq!(wf.waterfall_items[1].start_y, 1000.0);
        assert_eq!(wf.waterfall_items[1].end_y, 600.0);
        assert_eq!(wf.waterfall_items[3].kind, RbChartWaterfallKind::Total);
        assert_eq!(wf.waterfall_items[3].end_y, 850.0);

        let sk = chart(
            r#"{"type":"sankey","nodes":[{"id":"inc","label":"Income"}],"links":[{"source":"inc","target":"tax","value":300},{"from":"inc","to":"inc","value":50},{"from":"inc","to":"zero","value":0}]}"#,
        )
        .unwrap();
        let sankey = sk.sankey.unwrap();
        assert_eq!(sankey.nodes.len(), 2);
        assert_eq!(sankey.nodes[0].label, "Income");
        assert_eq!(sankey.nodes[1].id, "tax");
        assert_eq!(sankey.links.len(), 1);
    }

    #[test]
    fn rejects_invalid_chart_specs_with_exact_messages() {
        assert_eq!(chart("{bad").unwrap_err(), "This chart isn't valid JSON.");
        assert_eq!(
            chart("[1,2]").unwrap_err(),
            "Unsupported chart type. Expected bar, stacked-bar, line, area, stacked-area, scatter, histogram, heatmap, calendar-heatmap, radar, sparkline, waterfall or sankey."
        );
        assert_eq!(
            chart(r#"{"type":"pie"}"#).unwrap_err(),
            "Unsupported chart type. Expected bar, stacked-bar, line, area, stacked-area, scatter, histogram, heatmap, calendar-heatmap, radar, sparkline, waterfall or sankey."
        );
        assert_eq!(
            chart(r#"{"type":"bar","categories":["A"],"series":[]}"#).unwrap_err(),
            "A bar chart needs 1 to 8 series."
        );
        assert_eq!(
            chart(r#"{"type":"scatter","series":[{"points":[[1,2]]},{"points":[[1,2]]},{"points":[[1,2]]},{"points":[[1,2]]}]}"#).unwrap_err(),
            "A scatter chart needs 1 to 3 series."
        );
        assert_eq!(
            chart(
                r#"{"type":"radar","categories":["A","B"],"series":[{"name":"S","values":[1,2]}]}"#
            )
            .unwrap_err(),
            "A radar chart needs 3 to 12 categories."
        );
        assert_eq!(
            chart(r#"{"type":"bar","categories":[],"series":[{"name":"S","values":[]}]}"#)
                .unwrap_err(),
            "A bar chart needs 1 to 60 categories."
        );
        assert_eq!(
            chart(r#"{"type":"bar","categories":["A"],"series":[{"values":[1]},{"values":[2]}]}"#)
                .unwrap_err(),
            "Each series needs a name."
        );
        assert_eq!(
            chart(r#"{"type":"bar","categories":["A","B"],"series":[{"name":"S","values":[1]}]}"#)
                .unwrap_err(),
            "Series \"S\" needs one value per category."
        );
        assert_eq!(
            chart(r#"{"type":"bar","categories":["A"],"series":[{"name":"S","values":[null]}]}"#)
                .unwrap_err(),
            "Series \"S\" needs one value per category."
        );
        assert_eq!(
            chart(r#"{"type":"scatter","series":[{"name":"S","points":[]}]}"#).unwrap_err(),
            "Each series needs 1 to 500 points."
        );
        assert_eq!(
            chart(r#"{"type":"histogram","values":[]}"#).unwrap_err(),
            "A histogram needs 1 to 2000 numeric values."
        );
        assert_eq!(
            chart(r#"{"type":"heatmap","xLabels":["A"],"yLabels":["1","2"],"matrix":[[1]]}"#)
                .unwrap_err(),
            "A heatmap matrix must have one row per yLabel."
        );
        assert_eq!(
            chart(r#"{"type":"heatmap","xLabels":["A","B"],"yLabels":["1"],"matrix":[[1]]}"#)
                .unwrap_err(),
            "Each heatmap row needs one value per xLabel."
        );
        assert_eq!(
            chart(r#"{"type":"heatmap","xLabels":["A"],"yLabels":["1"],"matrix":[[null]]}"#)
                .unwrap_err(),
            "A heatmap needs at least one numeric cell."
        );
        assert_eq!(
            chart(r#"{"type":"calendar-heatmap","days":[]}"#).unwrap_err(),
            "A calendar-heatmap needs 1 to 400 day entries."
        );
        assert_eq!(
            chart(r#"{"type":"calendar-heatmap","days":[{"date":"2026","value":1}]}"#).unwrap_err(),
            "Each calendar-heatmap day needs a YYYY-MM-DD date and numeric value."
        );
        assert_eq!(
            chart(r#"{"type":"sparkline","values":[1]}"#).unwrap_err(),
            "A sparkline needs 2 to 500 numeric values."
        );
        assert_eq!(
            chart(r#"{"type":"waterfall","items":[]}"#).unwrap_err(),
            "A waterfall chart needs 1 to 60 items."
        );
        assert_eq!(
            chart(
                r#"{"type":"waterfall","items":[{"label":"Start","value":10},{"label":"Missing"}]}"#
            )
            .unwrap_err(),
            "Waterfall item \u{201c}Missing\u{201d} needs a numeric value."
        );
        assert_eq!(
            chart(r#"{"type":"sankey","links":[]}"#).unwrap_err(),
            "A sankey chart needs at least one link with from, to, and positive value."
        );
        assert_eq!(
            chart(r#"{"type":"sankey","links":[{"from":"a","to":"a","value":5}]}"#).unwrap_err(),
            "Sankey links need valid from, to, and positive value."
        );
    }
}
