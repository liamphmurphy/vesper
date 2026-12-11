//! Port of `server/internal/sheets/charts_pivot.go`.
//!
//! Native charts bound to worksheet ranges and live pivot summaries over an
//! evaluated worksheet.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::SheetChart as SheetChartRow;

use super::formula::evaluate_workbook;
use super::formula_types::{
    EvaluatedCell, EvaluatedSheet, EvaluatedWorkbook, col_to_index, format_cell_ref, index_to_col,
};
use super::service::{Service, db, json_err};
use super::shared::{
    clean_column_list, find_evaluated_sheet, normalize_amount_string, resolve_range_bounds,
};

/// A native chart bound to a worksheet range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetChart {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub workbook_id: Uuid,
    pub sheet_name: String,
    pub title: String,
    /// line|bar|stacked_bar|area|waterfall|pie
    pub chart_type: String,
    pub range_a1: String,
    pub category_col: String,
    pub value_cols: Vec<String>,
    pub options: Value,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Configures a new native chart on a workbook.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateChartInput {
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub chart_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub range_a1: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category_col: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_cols: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    #[serde(default)]
    pub position: i32,
}

/// Patches an existing chart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateChartInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_a1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_col: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_cols: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i32>,
}

/// One numeric series evaluated from a chart's range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    pub values: Vec<f64>,
    pub color_hint: String,
}

/// One delta bar or the final total bar in a waterfall chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaterfallStep {
    pub label: String,
    pub delta: f64,
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_total: bool,
}

/// One slice of a pie chart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PieSlice {
    pub label: String,
    pub value: f64,
    pub percent: f64,
    pub color_hint: String,
}

/// The resolved series data for rendering a chart in Sheets or Knowledge embeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedChart {
    pub chart: SheetChart,
    pub categories: Vec<String>,
    pub series: Vec<ChartSeries>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waterfall: Vec<WaterfallStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slices: Vec<PieSlice>,
    pub total: f64,
}

/// Filters rows before pivot aggregation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotFilter {
    pub field: String,
    /// eq|neq|contains|gt|gte|lt|lte
    #[serde(default)]
    pub op: String,
    #[serde(default)]
    pub value: String,
}

/// Configures a live pivot summary over an evaluated worksheet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotQueryInput {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sheet_name: String,
    #[serde(default)]
    pub row_field: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub col_field: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value_field: String,
    /// sum|avg|count|min|max (default sum)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agg: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<PivotFilter>,
    /// label|total
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sort_by: String,
    /// asc|desc
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sort_dir: String,
}

/// One grouped row in a [`PivotResult`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotRow {
    pub key: String,
    pub values: BTreeMap<String, f64>,
    pub total: f64,
    pub count: i64,
}

/// The computed pivot table with row, column, and grand totals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotResult {
    pub sheet_name: String,
    pub row_field: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub col_field: String,
    pub value_field: String,
    pub agg: String,
    pub col_keys: Vec<String>,
    pub rows: Vec<PivotRow>,
    pub col_totals: BTreeMap<String, f64>,
    pub grand_total: f64,
    pub total_rows: i64,
}

const CHART_PALETTE: [&str; 8] = [
    "#6366f1", // indigo
    "#10b981", // emerald
    "#f59e0b", // amber
    "#ef4444", // red
    "#06b6d4", // cyan
    "#8b5cf6", // violet
    "#ec4899", // pink
    "#14b8a6", // teal
];

fn palette(i: usize) -> String {
    CHART_PALETTE[i % CHART_PALETTE.len()].to_string()
}

fn valid_chart_type(raw: &str) -> Result<String, AppError> {
    let t = raw.trim().to_lowercase();
    match t.as_str() {
        "line" | "bar" | "stacked_bar" | "area" | "waterfall" | "pie" => Ok(t),
        _ => Err(AppError::invalid(
            "chart_type",
            "must be line, bar, stacked_bar, area, waterfall, or pie",
        )),
    }
}

const CHART_COLUMNS: &str = "id, workspace_id, user_id, workbook_id, sheet_name, title, chart_type, range_a1, category_col, value_cols_json, options_json, position, created_at, updated_at";

fn chart_from_row(row: SheetChartRow) -> SheetChart {
    // Go ignores malformed value_cols_json and defaults empty options to `{}`.
    let value_cols: Vec<String> = serde_json::from_value(row.value_cols_json).unwrap_or_default();
    let options = match row.options_json {
        Value::Null => json!({}),
        v => v,
    };
    SheetChart {
        id: row.id,
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        workbook_id: row.workbook_id,
        sheet_name: row.sheet_name,
        title: row.title,
        chart_type: row.chart_type,
        range_a1: row.range_a1,
        category_col: row.category_col,
        value_cols,
        options,
        position: row.position,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// Go treats an absent or blank `json.RawMessage` as "not provided".
fn has_options(v: &Option<Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

impl Service {
    /// All saved charts for a workbook ordered by position.
    pub async fn list_charts(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
    ) -> Result<Vec<SheetChart>, AppError> {
        self.load_workbook_pool(ws, user, workbook_id).await?;
        let rows = sqlx::query_as::<_, SheetChartRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {CHART_COLUMNS}
FROM sheet_charts
WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
ORDER BY position ASC, created_at ASC"
        )))
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(chart_from_row).collect())
    }

    /// Creates a new native chart definition attached to a workbook.
    pub async fn create_chart(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: CreateChartInput,
    ) -> Result<SheetChart, AppError> {
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let title = input.title.trim();
        if title.is_empty() {
            return Err(AppError::invalid("title", "must not be empty"));
        }
        let chart_type = valid_chart_type(&input.chart_type)?;
        let mut sheet_name = input.sheet_name.trim().to_string();
        if sheet_name.is_empty()
            && let Some(first) = wb.sheets.first()
        {
            sheet_name = first.name.clone();
        }
        if sheet_name.is_empty() {
            return Err(AppError::invalid("sheet_name", "must not be empty"));
        }
        let value_cols = clean_column_list(&input.value_cols);
        let options = if has_options(&input.options) {
            input.options.clone().unwrap_or_else(|| json!({}))
        } else {
            json!({})
        };
        let row = sqlx::query_as::<_, SheetChartRow>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO sheet_charts (
workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
range_a1, category_col, value_cols_json, options_json, position
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING {CHART_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(workbook_id)
        .bind(sheet_name)
        .bind(title)
        .bind(chart_type)
        .bind(input.range_a1.trim())
        .bind(input.category_col.trim())
        .bind(serde_json::to_value(&value_cols).map_err(json_err)?)
        .bind(options)
        .bind(input.position)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(chart_from_row(row))
    }

    /// Patches a saved chart definition.
    pub async fn update_chart(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        chart_id: Uuid,
        input: UpdateChartInput,
    ) -> Result<SheetChart, AppError> {
        let mut ch = self.load_chart(ws, user, workbook_id, chart_id).await?;
        if let Some(t) = &input.title {
            let t = t.trim();
            if t.is_empty() {
                return Err(AppError::invalid("title", "must not be empty"));
            }
            ch.title = t.to_string();
        }
        if let Some(sn) = &input.sheet_name {
            let sn = sn.trim();
            if sn.is_empty() {
                return Err(AppError::invalid("sheet_name", "must not be empty"));
            }
            ch.sheet_name = sn.to_string();
        }
        if let Some(ct) = &input.chart_type {
            ch.chart_type = valid_chart_type(ct)?;
        }
        if let Some(r) = &input.range_a1 {
            ch.range_a1 = r.trim().to_string();
        }
        if let Some(c) = &input.category_col {
            ch.category_col = c.trim().to_string();
        }
        if let Some(v) = &input.value_cols {
            ch.value_cols = clean_column_list(v);
        }
        if has_options(&input.options)
            && let Some(o) = input.options
        {
            ch.options = o;
        }
        if let Some(p) = input.position {
            ch.position = p;
        }
        let row = sqlx::query_as::<_, SheetChartRow>(sqlx::AssertSqlSafe(format!(
            "UPDATE sheet_charts
SET sheet_name = $1, title = $2, chart_type = $3, range_a1 = $4,
category_col = $5, value_cols_json = $6, options_json = $7,
position = $8, updated_at = now()
WHERE id = $9 AND workbook_id = $10 AND workspace_id = $11 AND user_id = $12
RETURNING {CHART_COLUMNS}"
        )))
        .bind(&ch.sheet_name)
        .bind(&ch.title)
        .bind(&ch.chart_type)
        .bind(&ch.range_a1)
        .bind(&ch.category_col)
        .bind(serde_json::to_value(&ch.value_cols).map_err(json_err)?)
        .bind(&ch.options)
        .bind(ch.position)
        .bind(chart_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(chart_from_row(row))
    }

    /// Removes a chart from a workbook.
    pub async fn delete_chart(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        chart_id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM sheet_charts
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4",
        )
        .bind(chart_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Loads a workbook and chart definition and returns the evaluated chart data.
    pub async fn evaluate_chart(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        chart_id: Uuid,
    ) -> Result<EvaluatedChart, AppError> {
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let ch = self.load_chart(ws, user, workbook_id, chart_id).await?;
        let ev = evaluate_workbook(&wb.sheets);
        evaluate_chart_spec(&ev, ch)
    }

    /// Groups evaluated rows of a worksheet by `row_field` (and optional
    /// `col_field`), aggregates `value_field` using sum/avg/count/min/max, and
    /// computes row/column/grand totals.
    pub async fn query_pivot(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: PivotQueryInput,
    ) -> Result<PivotResult, AppError> {
        let row_field = input.row_field.trim();
        if row_field.is_empty() {
            return Err(AppError::invalid("row_field", "must not be empty"));
        }
        let mut agg = input.agg.trim().to_lowercase();
        if agg.is_empty() {
            agg = "sum".into();
        }
        if !matches!(agg.as_str(), "sum" | "avg" | "count" | "min" | "max") {
            return Err(AppError::invalid(
                "agg",
                "must be sum, avg, count, min, or max",
            ));
        }
        let val_field = input.value_field.trim();
        if val_field.is_empty() && agg != "count" {
            return Err(AppError::invalid(
                "value_field",
                format!("is required for {agg} aggregation"),
            ));
        }
        let wb = self.load_workbook_pool(ws, user, workbook_id).await?;
        let ev = evaluate_workbook(&wb.sheets);
        let target = find_evaluated_sheet(&ev, &input.sheet_name)?;
        evaluate_pivot(
            target,
            &PivotQueryInput {
                sheet_name: target.name.clone(),
                row_field: row_field.to_string(),
                col_field: input.col_field.trim().to_string(),
                value_field: val_field.to_string(),
                agg,
                filters: input.filters,
                sort_by: input.sort_by,
                sort_dir: input.sort_dir,
            },
        )
    }

    async fn load_chart(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        chart_id: Uuid,
    ) -> Result<SheetChart, AppError> {
        sqlx::query_as::<_, SheetChartRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {CHART_COLUMNS}
FROM sheet_charts
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4"
        )))
        .bind(chart_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .map(chart_from_row)
        .ok_or(AppError::NotFound)
    }
}

fn cell_display(sheet: &EvaluatedSheet, c: i64, r: i64) -> String {
    sheet
        .cells
        .get(&format_cell_ref(c, r))
        .map(|ec| ec.display.trim().to_string())
        .unwrap_or_default()
}

/// Computes categories, typed numeric series, waterfall steps, and pie slices
/// from an already-evaluated workbook and a chart specification.
pub fn evaluate_chart_spec(
    wb: &EvaluatedWorkbook,
    chart: SheetChart,
) -> Result<EvaluatedChart, AppError> {
    let mut sheet_name = chart.sheet_name.clone();
    let mut range_spec = chart.range_a1.trim().to_string();
    if let Some(idx) = range_spec.find('!')
        && idx > 0
    {
        if sheet_name.is_empty() {
            sheet_name = range_spec[..idx]
                .trim()
                .trim_matches(|c| c == '\'' || c == '"')
                .to_string();
        }
        range_spec = range_spec[idx + 1..].trim().to_string();
    }
    let target = find_evaluated_sheet(wb, &sheet_name)?;
    let (c1, r1, c2, r2) = resolve_range_bounds(target, &range_spec)?;
    if c1 == 0 || r1 == 0 || c2 < c1 || r2 < r1 {
        return Ok(EvaluatedChart {
            chart,
            categories: Vec::new(),
            series: Vec::new(),
            waterfall: Vec::new(),
            slices: Vec::new(),
            total: 0.0,
        });
    }

    // Determine whether the first row of the range is a header row.
    let has_header = (c1..=c2).any(|c| {
        target
            .cells
            .get(&format_cell_ref(c, r1))
            .is_some_and(|ec| eval_cell_float(ec).is_none() && !ec.display.trim().is_empty())
    });

    let header_by_col: BTreeMap<i64, String> = (c1..=c2)
        .map(|c| {
            let h = if has_header {
                cell_display(target, c, r1)
            } else {
                String::new()
            };
            (c, if h.is_empty() { index_to_col(c) } else { h })
        })
        .collect();
    let data_start_row = if has_header { r1 + 1 } else { r1 };

    let resolve_col = |spec: &str| -> Option<i64> {
        let spec = spec.trim();
        if spec.is_empty() {
            return None;
        }
        let lower = spec.to_lowercase();
        for c in c1..=c2 {
            if header_by_col
                .get(&c)
                .is_some_and(|h| h.to_lowercase() == lower)
            {
                return Some(c);
            }
        }
        col_to_index(spec).filter(|idx| *idx >= c1 && *idx <= c2)
    };

    let cat_col = resolve_col(&chart.category_col).unwrap_or(c1);
    let mut val_cols: Vec<i64> = chart
        .value_cols
        .iter()
        .filter_map(|vc| resolve_col(vc))
        .collect();
    if val_cols.is_empty() {
        val_cols = (c1..=c2).filter(|c| *c != cat_col).collect();
        if val_cols.is_empty() {
            val_cols = vec![cat_col];
        }
    }

    let mut categories = Vec::new();
    let mut series: Vec<ChartSeries> = val_cols
        .iter()
        .enumerate()
        .map(|(i, c)| ChartSeries {
            name: header_by_col.get(c).cloned().unwrap_or_default(),
            values: Vec::new(),
            color_hint: palette(i),
        })
        .collect();

    for r in data_start_row..=r2 {
        let mut cat_label = cell_display(target, cat_col, r);
        let mut row_has_any = !cat_label.is_empty();
        let mut vals = vec![0.0; val_cols.len()];
        for (i, c) in val_cols.iter().enumerate() {
            if let Some(ec) = target.cells.get(&format_cell_ref(*c, r)) {
                if !ec.display.trim().is_empty() {
                    row_has_any = true;
                }
                if let Some(f) = eval_cell_float(ec) {
                    vals[i] = f;
                }
            }
        }
        if !row_has_any {
            continue;
        }
        if cat_label.is_empty() {
            cat_label = format!("Row {r}");
        }
        categories.push(cat_label);
        for (s, v) in series.iter_mut().zip(vals) {
            s.values.push(v);
        }
    }

    let mut out = EvaluatedChart {
        chart,
        categories,
        series,
        waterfall: Vec::new(),
        slices: Vec::new(),
        total: 0.0,
    };

    // Total from the first series.
    if let Some(first) = out.series.first() {
        out.total = first.values.iter().sum();
    }

    match out.chart.chart_type.to_lowercase().as_str() {
        "waterfall" => {
            if let Some(first) = out.series.first() {
                let mut steps = Vec::with_capacity(out.categories.len() + 1);
                let mut running = 0.0;
                for (label, delta) in out.categories.iter().zip(&first.values) {
                    let next = running + delta;
                    steps.push(WaterfallStep {
                        label: label.clone(),
                        delta: *delta,
                        start: running,
                        end: next,
                        is_total: false,
                    });
                    running = next;
                }
                steps.push(WaterfallStep {
                    label: "Total".into(),
                    delta: running,
                    start: 0.0,
                    end: running,
                    is_total: true,
                });
                out.waterfall = steps;
                out.total = running;
            }
        }
        "pie" => {
            if let Some(first) = out.series.first() {
                let abs_sum: f64 = first.values.iter().map(|v| v.abs()).sum();
                out.slices = out
                    .categories
                    .iter()
                    .zip(&first.values)
                    .enumerate()
                    .map(|(i, (label, v))| {
                        let val = v.abs();
                        let pct = if abs_sum > 0.0 {
                            val / abs_sum * 100.0
                        } else {
                            0.0
                        };
                        PieSlice {
                            label: label.clone(),
                            value: val,
                            percent: (pct * 100.0).round() / 100.0,
                            color_hint: palette(i),
                        }
                    })
                    .collect();
                out.total = abs_sum;
            }
        }
        _ => {}
    }
    Ok(out)
}

#[derive(Default, Clone, Copy)]
struct Accum {
    sum: f64,
    count: i64,
    min: f64,
    max: f64,
    has: bool,
}

impl Accum {
    fn add(&mut self, agg: &str, v: f64, has_num: bool) {
        if agg == "count" {
            self.count += 1;
            self.sum += 1.0;
            self.has = true;
            return;
        }
        if !has_num {
            return;
        }
        if !self.has {
            self.min = v;
            self.max = v;
            self.has = true;
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.sum += v;
        self.count += 1;
    }

    fn finish(&self, agg: &str) -> f64 {
        match agg {
            "count" => self.count as f64,
            "avg" if self.count == 0 => 0.0,
            "avg" => self.sum / self.count as f64,
            "min" if !self.has => 0.0,
            "min" => self.min,
            "max" if !self.has => 0.0,
            "max" => self.max,
            _ => self.sum,
        }
    }
}

/// Executes a pivot aggregation on an already-evaluated sheet.
pub fn evaluate_pivot(
    target: &EvaluatedSheet,
    input: &PivotQueryInput,
) -> Result<PivotResult, AppError> {
    let (c1, r1, c2, r2) = resolve_range_bounds(target, "")?;
    if c1 == 0 || r1 == 0 || r2 < r1 + 1 {
        return Ok(PivotResult {
            sheet_name: target.name.clone(),
            row_field: input.row_field.clone(),
            col_field: input.col_field.clone(),
            value_field: input.value_field.clone(),
            agg: input.agg.clone(),
            col_keys: Vec::new(),
            rows: Vec::new(),
            col_totals: BTreeMap::new(),
            grand_total: 0.0,
            total_rows: 0,
        });
    }
    let agg = input.agg.as_str();

    let mut col_by_name: BTreeMap<String, i64> = BTreeMap::new();
    for c in c1..=c2 {
        let mut h = cell_display(target, c, r1);
        if h.is_empty() {
            h = index_to_col(c);
        }
        col_by_name.insert(h.to_lowercase(), c);
    }
    let find_col = |name: &str| -> Option<i64> {
        col_by_name
            .get(&name.trim().to_lowercase())
            .copied()
            .or_else(|| col_to_index(name).filter(|idx| *idx >= c1 && *idx <= c2))
    };
    let not_found = |field: &str, name: &str| {
        AppError::invalid(
            field,
            format!("column {name:?} not found in sheet {:?}", target.name),
        )
    };

    let row_col =
        find_col(&input.row_field).ok_or_else(|| not_found("row_field", &input.row_field))?;
    let col_col = if input.col_field.is_empty() {
        0
    } else {
        find_col(&input.col_field).ok_or_else(|| not_found("col_field", &input.col_field))?
    };
    let val_col = if input.value_field.is_empty() {
        0
    } else {
        find_col(&input.value_field).ok_or_else(|| not_found("value_field", &input.value_field))?
    };

    let mut col_key_set = BTreeSet::new();
    let mut grid: BTreeMap<String, BTreeMap<String, Accum>> = BTreeMap::new();
    let mut row_totals: BTreeMap<String, Accum> = BTreeMap::new();
    let mut col_totals: BTreeMap<String, Accum> = BTreeMap::new();
    let mut grand = Accum::default();
    let mut matched_rows = 0i64;

    let default_col_key = if input.value_field.is_empty() {
        input.agg.clone()
    } else {
        input.value_field.clone()
    };

    for r in (r1 + 1)..=r2 {
        if !matches_pivot_filters(target, r, &col_by_name, &input.filters) {
            continue;
        }
        let mut r_key = cell_display(target, row_col, r);
        if r_key.is_empty() {
            // Skip completely empty rows.
            if (c1..=c2).all(|c| cell_display(target, c, r).is_empty()) {
                continue;
            }
            r_key = "(blank)".into();
        }
        let mut c_key = default_col_key.clone();
        if col_col > 0 {
            c_key = cell_display(target, col_col, r);
            if c_key.is_empty() {
                c_key = "(blank)".into();
            }
        }
        col_key_set.insert(c_key.clone());

        let (mut v, mut has_num) = (0.0, false);
        if val_col > 0
            && let Some(f) = target
                .cells
                .get(&format_cell_ref(val_col, r))
                .and_then(eval_cell_float)
        {
            v = f;
            has_num = true;
        }
        grid.entry(r_key.clone())
            .or_default()
            .entry(c_key.clone())
            .or_default()
            .add(agg, v, has_num);
        row_totals.entry(r_key).or_default().add(agg, v, has_num);
        col_totals.entry(c_key).or_default().add(agg, v, has_num);
        grand.add(agg, v, has_num);
        matched_rows += 1;
    }

    let col_keys: Vec<String> = col_key_set.into_iter().collect();
    let mut rows: Vec<PivotRow> = grid
        .iter()
        .map(|(r_key, cols)| {
            let values = col_keys
                .iter()
                .map(|ck| (ck.clone(), cols.get(ck).map_or(0.0, |a| a.finish(agg))))
                .collect();
            let rt = row_totals.get(r_key).copied().unwrap_or_default();
            PivotRow {
                key: r_key.clone(),
                values,
                total: rt.finish(agg),
                count: rt.count,
            }
        })
        .collect();

    let sort_by_total = input.sort_by.trim().to_lowercase() == "total";
    let desc = input.sort_dir.trim().eq_ignore_ascii_case("desc");
    rows.sort_by(|a, b| {
        let by_key = a.key.to_lowercase().cmp(&b.key.to_lowercase());
        let ord = if sort_by_total && a.total != b.total {
            a.total.total_cmp(&b.total)
        } else {
            by_key
        };
        if desc { ord.reverse() } else { ord }
    });

    let final_col_totals = col_keys
        .iter()
        .filter_map(|ck| col_totals.get(ck).map(|a| (ck.clone(), a.finish(agg))))
        .collect();

    Ok(PivotResult {
        sheet_name: target.name.clone(),
        row_field: input.row_field.clone(),
        col_field: input.col_field.clone(),
        value_field: input.value_field.clone(),
        agg: input.agg.clone(),
        col_keys,
        rows,
        col_totals: final_col_totals,
        grand_total: grand.finish(agg),
        total_rows: matched_rows,
    })
}

/// A cell's numeric value: its evaluated number, else its display (or raw)
/// text parsed as an amount.
fn eval_cell_float(ec: &EvaluatedCell) -> Option<f64> {
    if let Value::Number(n) = &ec.value
        && let Some(f) = n.as_f64()
        && f.is_finite()
    {
        return Some(f);
    }
    let mut s = ec.display.trim();
    if s.is_empty() {
        s = ec.raw.trim();
    }
    if s.is_empty() {
        return None;
    }
    let clean = normalize_amount_string(s.strip_suffix('%').unwrap_or(s));
    clean.parse::<f64>().ok()
}

fn matches_pivot_filters(
    target: &EvaluatedSheet,
    row: i64,
    col_by_name: &BTreeMap<String, i64>,
    filters: &[PivotFilter],
) -> bool {
    for f in filters {
        let col = match col_by_name.get(&f.field.trim().to_lowercase()) {
            Some(c) => *c,
            None => match col_to_index(&f.field) {
                Some(c) => c,
                None => return false,
            },
        };
        let ec = target.cells.get(&format_cell_ref(col, row));
        let actual = ec.map(|e| e.display.trim().to_string()).unwrap_or_default();
        let want = f.value.trim();
        let op = match f.op.trim().to_lowercase().as_str() {
            "" => "eq".to_string(),
            o => o.to_string(),
        };
        match op.as_str() {
            "eq" | "=" => {
                if actual.to_lowercase() != want.to_lowercase() {
                    return false;
                }
            }
            "neq" | "!=" => {
                if actual.to_lowercase() == want.to_lowercase() {
                    return false;
                }
            }
            "contains" => {
                if !actual.to_lowercase().contains(&want.to_lowercase()) {
                    return false;
                }
            }
            "gt" | ">" | "gte" | ">=" | "lt" | "<" | "lte" | "<=" => {
                let af = ec.and_then(eval_cell_float);
                let tf = normalize_amount_string(want).parse::<f64>().ok();
                let (Some(af), Some(tf)) = (af, tf) else {
                    return false;
                };
                let ok = match op.as_str() {
                    "gt" | ">" => af > tf,
                    "gte" | ">=" => af >= tf,
                    "lt" | "<" => af < tf,
                    _ => af <= tf,
                };
                if !ok {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}
