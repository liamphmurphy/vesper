//! Pure-Rust client-side pivot grouping, filtering, and aggregation (`pivot.*`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "pivot.compute" => {
            #[derive(Deserialize)]
            struct Req {
                #[serde(default)]
                sheet_name: Option<String>,
                #[serde(default)]
                headers: Vec<String>,
                #[serde(default)]
                rows: Vec<Vec<String>>,
                query: PivotQuery,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let result = compute_pivot(
                req.sheet_name.as_deref(),
                &req.headers,
                &req.rows,
                &req.query,
            );
            serde_json::to_string(&result).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown pivot op: {op}")),
    }
}

/// Filter applied to worksheet rows before pivot aggregation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotFilter {
    pub field: String,
    #[serde(default = "default_filter_op")]
    pub op: String,
    pub value: String,
}

fn default_filter_op() -> String {
    "eq".to_string()
}

/// Query specification matching `SheetPivotQuery`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotQuery {
    #[serde(default)]
    pub sheet_name: Option<String>,
    pub row_field: String,
    #[serde(default)]
    pub col_field: Option<String>,
    #[serde(default)]
    pub value_field: Option<String>,
    #[serde(default = "default_agg")]
    pub agg: String,
    #[serde(default)]
    pub filters: Option<Vec<PivotFilter>>,
    #[serde(default)]
    pub sort_by: Option<String>,
    #[serde(default)]
    pub sort_dir: Option<String>,
}

fn default_agg() -> String {
    "sum".to_string()
}

/// One grouped row matching `SheetPivotRow`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotRow {
    pub key: String,
    pub values: BTreeMap<String, f64>,
    pub total: f64,
    pub count: usize,
}

/// Computed pivot summary table matching `SheetPivotResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotResult {
    pub sheet_name: String,
    pub row_field: String,
    pub col_field: Option<String>,
    pub value_field: String,
    pub agg: String,
    pub col_keys: Vec<String>,
    pub rows: Vec<PivotRow>,
    pub col_totals: BTreeMap<String, f64>,
    pub grand_total: f64,
    pub total_rows: usize,
}

#[derive(Debug, Clone, Default)]
struct Bucket {
    sum: f64,
    count: usize,
    numeric_count: usize,
    min: Option<f64>,
    max: Option<f64>,
}

impl Bucket {
    fn push(&mut self, value: Option<f64>) {
        self.count += 1;
        if let Some(v) = value
            && v.is_finite()
        {
            self.sum += v;
            self.numeric_count += 1;
            self.min = Some(match self.min {
                Some(cur) => cur.min(v),
                None => v,
            });
            self.max = Some(match self.max {
                Some(cur) => cur.max(v),
                None => v,
            });
        }
    }

    fn aggregate(&self, agg: &str) -> f64 {
        let raw = match agg {
            "count" => self.count as f64,
            "avg" | "average" => {
                if self.numeric_count == 0 {
                    0.0
                } else {
                    self.sum / (self.numeric_count as f64)
                }
            }
            "min" => self.min.unwrap_or(0.0),
            "max" => self.max.unwrap_or(0.0),
            _ => self.sum,
        };
        if raw.is_finite() { raw } else { 0.0 }
    }
}

/// Computes a pivot summary table from tabular `headers` and `rows`.
pub fn compute_pivot(
    sheet_name: Option<&str>,
    headers: &[String],
    rows: &[Vec<String>],
    query: &PivotQuery,
) -> PivotResult {
    let agg = normalize_agg(&query.agg);
    let resolved_sheet = query
        .sheet_name
        .as_deref()
        .or(sheet_name)
        .unwrap_or("")
        .to_string();
    let value_field = query.value_field.clone().unwrap_or_default();

    let Some(row_idx) = find_header_index(headers, &query.row_field) else {
        return PivotResult {
            sheet_name: resolved_sheet,
            row_field: query.row_field.clone(),
            col_field: query.col_field.clone(),
            value_field,
            agg: agg.to_string(),
            col_keys: Vec::new(),
            rows: Vec::new(),
            col_totals: BTreeMap::new(),
            grand_total: 0.0,
            total_rows: 0,
        };
    };

    let col_idx = query
        .col_field
        .as_deref()
        .and_then(|name| find_header_index(headers, name));
    let val_idx = query
        .value_field
        .as_deref()
        .and_then(|name| find_header_index(headers, name));

    let filters = query.filters.as_deref().unwrap_or(&[]);

    let mut col_key_set: BTreeSet<String> = BTreeSet::new();
    let mut row_buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut cell_buckets: BTreeMap<String, BTreeMap<String, Bucket>> = BTreeMap::new();
    let mut col_total_buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut grand_bucket = Bucket::default();
    let mut total_rows: usize = 0;

    for row in rows {
        if !matches_all_filters(headers, row, filters) {
            continue;
        }
        total_rows += 1;

        let row_key = row
            .get(row_idx)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("(blank)")
            .to_string();

        let num_val = val_idx
            .and_then(|idx| row.get(idx))
            .and_then(|s| parse_numeric(s));

        row_buckets
            .entry(row_key.clone())
            .or_default()
            .push(num_val);
        grand_bucket.push(num_val);

        if let Some(c_idx) = col_idx {
            let col_key = row
                .get(c_idx)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("(blank)")
                .to_string();
            col_key_set.insert(col_key.clone());
            cell_buckets
                .entry(row_key)
                .or_default()
                .entry(col_key.clone())
                .or_default()
                .push(num_val);
            col_total_buckets.entry(col_key).or_default().push(num_val);
        }
    }

    let col_keys: Vec<String> = col_key_set.into_iter().collect();
    let mut out_rows: Vec<PivotRow> = Vec::with_capacity(row_buckets.len());

    for (key, bucket) in &row_buckets {
        let mut values = BTreeMap::new();
        if let Some(cols_for_row) = cell_buckets.get(key) {
            for col_key in &col_keys {
                if let Some(cb) = cols_for_row.get(col_key) {
                    values.insert(col_key.clone(), cb.aggregate(agg));
                }
            }
        }
        out_rows.push(PivotRow {
            key: key.clone(),
            values,
            total: bucket.aggregate(agg),
            count: bucket.count,
        });
    }

    sort_pivot_rows(
        &mut out_rows,
        query.sort_by.as_deref(),
        query.sort_dir.as_deref(),
    );

    let mut col_totals = BTreeMap::new();
    for (col_key, bucket) in &col_total_buckets {
        col_totals.insert(col_key.clone(), bucket.aggregate(agg));
    }

    PivotResult {
        sheet_name: resolved_sheet,
        row_field: query.row_field.clone(),
        col_field: query.col_field.clone(),
        value_field,
        agg: agg.to_string(),
        col_keys,
        rows: out_rows,
        col_totals,
        grand_total: grand_bucket.aggregate(agg),
        total_rows,
    }
}

fn normalize_agg(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "avg" | "average" => "avg",
        "count" => "count",
        "min" => "min",
        "max" => "max",
        _ => "sum",
    }
}

fn find_header_index(headers: &[String], name: &str) -> Option<usize> {
    let target = name.trim();
    if target.is_empty() {
        return None;
    }
    headers
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(target))
}

fn parse_numeric(raw: &str) -> Option<f64> {
    let cleaned = raw.trim().replace([',', '$'], "");
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn matches_all_filters(headers: &[String], row: &[String], filters: &[PivotFilter]) -> bool {
    for filter in filters {
        let Some(idx) = find_header_index(headers, &filter.field) else {
            return false;
        };
        let cell = row.get(idx).map(|s| s.trim()).unwrap_or("");
        let target = filter.value.trim();
        let passed = match filter.op.trim().to_ascii_lowercase().as_str() {
            "eq" | "=" | "==" => cell.eq_ignore_ascii_case(target),
            "neq" | "!=" => !cell.eq_ignore_ascii_case(target),
            "contains" => cell
                .to_ascii_lowercase()
                .contains(&target.to_ascii_lowercase()),
            "gt" => compare_numeric(cell, target, |a, b| a > b),
            "gte" => compare_numeric(cell, target, |a, b| a >= b),
            "lt" => compare_numeric(cell, target, |a, b| a < b),
            "lte" => compare_numeric(cell, target, |a, b| a <= b),
            _ => true,
        };
        if !passed {
            return false;
        }
    }
    true
}

fn compare_numeric(lhs: &str, rhs: &str, cmp: fn(f64, f64) -> bool) -> bool {
    match (parse_numeric(lhs), parse_numeric(rhs)) {
        (Some(a), Some(b)) => cmp(a, b),
        _ => false,
    }
}

fn sort_pivot_rows(rows: &mut [PivotRow], sort_by: Option<&str>, sort_dir: Option<&str>) {
    let by = sort_by.unwrap_or("key").trim().to_ascii_lowercase();
    let desc = sort_dir
        .map(|d| d.trim().eq_ignore_ascii_case("desc"))
        .unwrap_or(false);

    rows.sort_by(|a, b| {
        let ord = match by.as_str() {
            "total" => a.total.total_cmp(&b.total).then_with(|| a.key.cmp(&b.key)),
            "count" => a.count.cmp(&b.count).then_with(|| a.key.cmp(&b.key)),
            _ => a.key.cmp(&b.key),
        };
        if desc { ord.reverse() } else { ord }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data() -> (Vec<String>, Vec<Vec<String>>) {
        let headers = vec![
            "category".to_string(),
            "month".to_string(),
            "amount".to_string(),
        ];
        let rows = vec![
            vec!["Groceries".into(), "2026-10".into(), "120.5".into()],
            vec!["Groceries".into(), "2026-10".into(), "200.0".into()],
            vec!["Groceries".into(), "2026-11".into(), "280.0".into()],
            vec!["Travel".into(), "2026-10".into(), "500.0".into()],
            vec!["Travel".into(), "2026-11".into(), "150.0".into()],
        ];
        (headers, rows)
    }

    #[test]
    fn compute_pivot_2d_sum_and_totals() {
        let (headers, rows) = sample_data();
        let query = PivotQuery {
            sheet_name: Some("Transactions".to_string()),
            row_field: "category".to_string(),
            col_field: Some("month".to_string()),
            value_field: Some("amount".to_string()),
            agg: "sum".to_string(),
            filters: None,
            sort_by: Some("total".to_string()),
            sort_dir: Some("desc".to_string()),
        };
        let res = compute_pivot(None, &headers, &rows, &query);
        assert_eq!(res.sheet_name, "Transactions");
        assert_eq!(res.col_keys, vec!["2026-10", "2026-11"]);
        assert_eq!(res.total_rows, 5);
        assert!((res.grand_total - 1250.5).abs() < 1e-9);
        assert_eq!(res.rows.len(), 2);
        assert_eq!(res.rows[0].key, "Travel");
        assert!((res.rows[0].total - 650.0).abs() < 1e-9);
        assert_eq!(res.rows[1].key, "Groceries");
        assert!((res.rows[1].values["2026-10"] - 320.5).abs() < 1e-9);
        assert!((res.col_totals["2026-10"] - 820.5).abs() < 1e-9);
    }

    #[test]
    fn compute_pivot_with_filters_and_aggregates() {
        let (headers, rows) = sample_data();
        let query = PivotQuery {
            sheet_name: None,
            row_field: "category".to_string(),
            col_field: None,
            value_field: Some("amount".to_string()),
            agg: "avg".to_string(),
            filters: Some(vec![PivotFilter {
                field: "amount".to_string(),
                op: "gte".to_string(),
                value: "150".to_string(),
            }]),
            sort_by: None,
            sort_dir: None,
        };
        let res = compute_pivot(Some("Spend"), &headers, &rows, &query);
        assert_eq!(res.sheet_name, "Spend");
        assert_eq!(res.total_rows, 4);
        assert_eq!(res.rows.len(), 2);
        assert_eq!(res.rows[0].key, "Groceries");
        assert!((res.rows[0].total - 240.0).abs() < 1e-9);
        assert_eq!(res.rows[1].key, "Travel");
        assert!((res.rows[1].total - 325.0).abs() < 1e-9);
    }

    #[test]
    fn dispatch_pivot_compute() {
        let payload = r#"{
            "sheet_name": "Ledger",
            "headers": ["dept", "cost"],
            "rows": [["Eng", "100"], ["Eng", "250"], ["Ops", "50"]],
            "query": {
                "row_field": "dept",
                "value_field": "cost",
                "agg": "max"
            }
        }"#;
        let out = dispatch("pivot.compute", payload).unwrap();
        let parsed: PivotResult = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed.agg, "max");
        assert_eq!(parsed.rows.len(), 2);
        assert!((parsed.rows[0].total - 250.0).abs() < 1e-9);
        assert!((parsed.grand_total - 250.0).abs() < 1e-9);
    }
}
