//! Interactive data table (`datatable` / `data-table`) parser: JSON objects, JSON row arrays,
//! and RFC-style CSV.

use serde_json::Value;

use crate::RbError;

use super::json::{compact_number, trim, trimmed_string};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbDataTableColumnType {
    Text,
    Number,
    Currency,
    Percent,
    Duration,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbDataTableColumn {
    pub key: String,
    pub label: String,
    pub column_type: RbDataTableColumnType,
    pub currency_symbol: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RbDataTableCellValue {
    Text { value: String },
    Number { value: f64 },
    Bool { value: bool },
    Empty,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDataTableCell {
    pub key: String,
    pub value: RbDataTableCellValue,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDataTableRow {
    pub cells: Vec<RbDataTableCell>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDataTableSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub columns: Vec<RbDataTableColumn>,
    pub rows: Vec<RbDataTableRow>,
}

/// A row kept by the table's search box, with the keys the sort column compares.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDataTableViewRow {
    pub row: RbDataTableRow,
    /// Numeric sort key of the sort column's cell, when it reads as a number.
    pub sort_number: Option<f64>,
    /// Display text of the sort column's cell (the text fallback key).
    pub sort_text: String,
}

fn cell_of<'a>(row: &'a RbDataTableRow, key: &str) -> &'a RbDataTableCellValue {
    row.cells
        .iter()
        .rev()
        .find(|c| c.key == key)
        .map(|c| &c.value)
        .unwrap_or(&RbDataTableCellValue::Empty)
}

fn is_horizontal_space(c: char) -> bool {
    c == '\t'
        || (c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ))
}

/// Numeric reading of a cell for sorting (`$`, `%` and `,` stripped from text).
#[uniffi::export]
pub fn rb_data_cell_sort_number(value: RbDataTableCellValue) -> Option<f64> {
    match value {
        RbDataTableCellValue::Number { value } => Some(value),
        RbDataTableCellValue::Text { value } => {
            let cleaned = value.replace(['$', '%', ','], "");
            cleaned
                .trim_matches(is_horizontal_space)
                .parse::<f64>()
                .ok()
        }
        RbDataTableCellValue::Bool { value } => Some(if value { 1.0 } else { 0.0 }),
        RbDataTableCellValue::Empty => None,
    }
}

/// Unformatted text of a cell (what the search box also matches).
#[uniffi::export]
pub fn rb_data_cell_raw_text(value: RbDataTableCellValue) -> String {
    match value {
        RbDataTableCellValue::Text { value } => value,
        RbDataTableCellValue::Number { value } => compact_number(value),
        RbDataTableCellValue::Bool { value } => if value { "Yes" } else { "No" }.to_string(),
        RbDataTableCellValue::Empty => String::new(),
    }
}

/// A cell as the column displays it (currency, percent and duration formatting).
#[uniffi::export]
pub fn rb_data_cell_formatted(value: RbDataTableCellValue, column: RbDataTableColumn) -> String {
    match value {
        RbDataTableCellValue::Empty => "—".to_string(),
        RbDataTableCellValue::Bool { value } => if value { "Yes" } else { "No" }.to_string(),
        RbDataTableCellValue::Text { value } => {
            if value.is_empty() {
                "—".to_string()
            } else {
                value
            }
        }
        RbDataTableCellValue::Number { value: n } => match column.column_type {
            RbDataTableColumnType::Currency => {
                let abs_str = format!("{:.2}", n.abs());
                if n < 0.0 {
                    format!("-{}{abs_str}", column.currency_symbol)
                } else {
                    format!("{}{abs_str}", column.currency_symbol)
                }
            }
            RbDataTableColumnType::Percent => {
                let pct = if n != 0.0 && n.abs() < 1.0 {
                    n * 100.0
                } else {
                    n
                };
                format!("{}%", compact_number(pct))
            }
            RbDataTableColumnType::Duration => {
                if n.abs() >= 60_000.0 {
                    format!("{:.1}m", n / 60_000.0)
                } else if n.abs() >= 1_000.0 {
                    format!("{:.2}s", n / 1_000.0)
                } else {
                    format!("{}ms", n.round() as i64)
                }
            }
            _ => compact_number(n),
        },
    }
}

/// Rows matching `query` (case-insensitive, over formatted and raw cell text), in table order,
/// with the sort keys of `sort_key`'s column. Ordering stays with the caller's locale collation.
#[uniffi::export]
pub fn rb_data_table_view(
    spec: RbDataTableSpec,
    query: String,
    sort_key: Option<String>,
) -> Vec<RbDataTableViewRow> {
    let q = query.trim().to_lowercase();
    let sort_col = sort_key
        .as_deref()
        .and_then(|k| spec.columns.iter().find(|c| c.key == k));
    spec.rows
        .iter()
        .filter(|row| {
            q.is_empty()
                || spec.columns.iter().any(|col| {
                    let val = cell_of(row, &col.key).clone();
                    rb_data_cell_formatted(val.clone(), col.clone())
                        .to_lowercase()
                        .contains(&q)
                        || rb_data_cell_raw_text(val).to_lowercase().contains(&q)
                })
        })
        .map(|row| {
            let (sort_number, sort_text) = match sort_col {
                Some(col) => {
                    let val = cell_of(row, &col.key).clone();
                    (
                        rb_data_cell_sort_number(val.clone()),
                        rb_data_cell_formatted(val, col.clone()),
                    )
                }
                None => (None, String::new()),
            };
            RbDataTableViewRow {
                row: row.clone(),
                sort_number,
                sort_text,
            }
        })
        .collect()
}

/// The table as CSV with formatted cells (RFC 4180 quoting).
#[uniffi::export]
pub fn rb_data_table_csv(spec: RbDataTableSpec) -> String {
    fn escape(cell: &str) -> String {
        if cell.contains([',', '"', '\n']) {
            format!("\"{}\"", cell.replace('"', "\"\""))
        } else {
            cell.to_string()
        }
    }
    let mut lines = vec![
        spec.columns
            .iter()
            .map(|c| escape(&c.label))
            .collect::<Vec<_>>()
            .join(","),
    ];
    for row in &spec.rows {
        lines.push(
            spec.columns
                .iter()
                .map(|col| {
                    escape(&rb_data_cell_formatted(
                        cell_of(row, &col.key).clone(),
                        col.clone(),
                    ))
                })
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    lines.join("\n")
}

#[uniffi::export]
pub fn parse_rb_data_table(source: String) -> Result<RbDataTableSpec, RbError> {
    parse(&source)
}

fn parse(code: &str) -> Result<RbDataTableSpec, RbError> {
    let trimmed = trim(code);
    if trimmed.is_empty() {
        return Err(RbError::invalid("Data table block is empty."));
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return parse_json(trimmed);
    }
    parse_csv(trimmed)
}

fn parse_json(trimmed: &str) -> Result<RbDataTableSpec, RbError> {
    let root: Value = serde_json::from_str(trimmed)
        .map_err(|_| RbError::invalid("This datatable block isn't valid JSON."))?;

    let empty_map = serde_json::Map::new();
    let obj = root.as_object().unwrap_or(&empty_map);

    let raw_rows: &[Value] = if let Some(arr) = obj.get("rows").and_then(Value::as_array) {
        arr
    } else if let Some(arr) = root.as_array() {
        arr
    } else {
        &[]
    };

    let mut columns = Vec::new();
    if let Some(raw_cols) = obj.get("columns").and_then(Value::as_array) {
        for (idx, raw) in raw_cols.iter().enumerate() {
            if let Some(name) = trimmed_string(Some(raw)) {
                columns.push(RbDataTableColumn {
                    key: name.clone(),
                    label: name,
                    column_type: RbDataTableColumnType::Text,
                    currency_symbol: "$".to_string(),
                });
            } else if let Some(c) = raw.as_object()
                && let Some(key) =
                    trimmed_string(c.get("key")).or_else(|| trimmed_string(c.get("label")))
            {
                let label = trimmed_string(c.get("label")).unwrap_or_else(|| key.clone());
                let column_type = trimmed_string(c.get("type"))
                    .map(|t| parse_column_type(&t))
                    .unwrap_or(RbDataTableColumnType::Text);
                let currency_symbol =
                    trimmed_string(c.get("currency")).unwrap_or_else(|| "$".to_string());
                columns.push(RbDataTableColumn {
                    key,
                    label,
                    column_type,
                    currency_symbol,
                });
            } else {
                return Err(RbError::invalid(format!(
                    "Column {} needs a key or label.",
                    idx + 1
                )));
            }
        }
    } else if let Some(first_obj) = raw_rows.first().and_then(Value::as_object) {
        let mut keys: Vec<&String> = first_obj.keys().collect();
        keys.sort();
        for key in keys {
            columns.push(RbDataTableColumn {
                key: key.clone(),
                label: key.clone(),
                column_type: RbDataTableColumnType::Text,
                currency_symbol: "$".to_string(),
            });
        }
    }

    if columns.is_empty() || columns.len() > 24 {
        return Err(RbError::invalid("A datatable needs 1 to 24 columns."));
    }
    if raw_rows.is_empty() || raw_rows.len() > 500 {
        return Err(RbError::invalid("A datatable needs 1 to 500 rows."));
    }

    let mut rows = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let mut cells = Vec::with_capacity(columns.len());
        if let Some(dict) = raw.as_object() {
            for col in &columns {
                cells.push(RbDataTableCell {
                    key: col.key.clone(),
                    value: cell_value(dict.get(&col.key)),
                });
            }
        } else if let Some(arr) = raw.as_array() {
            for (i, col) in columns.iter().enumerate() {
                if i < arr.len() {
                    cells.push(RbDataTableCell {
                        key: col.key.clone(),
                        value: cell_value(Some(&arr[i])),
                    });
                }
            }
        } else {
            return Err(RbError::invalid(
                "Each datatable row must be a JSON object or array.",
            ));
        }
        rows.push(RbDataTableRow { cells });
    }

    Ok(RbDataTableSpec {
        title: trimmed_string(obj.get("title")),
        subtitle: trimmed_string(obj.get("subtitle")),
        columns,
        rows,
    })
}

fn parse_column_type(raw: &str) -> RbDataTableColumnType {
    match raw.to_lowercase().as_str() {
        "number" => RbDataTableColumnType::Number,
        "currency" => RbDataTableColumnType::Currency,
        "percent" => RbDataTableColumnType::Percent,
        "duration" => RbDataTableColumnType::Duration,
        "status" => RbDataTableColumnType::Status,
        _ => RbDataTableColumnType::Text,
    }
}

fn cell_value(v: Option<&Value>) -> RbDataTableCellValue {
    let Some(v) = v else {
        return RbDataTableCellValue::Empty;
    };
    match v {
        Value::String(s) => {
            if s.is_empty() {
                RbDataTableCellValue::Empty
            } else {
                RbDataTableCellValue::Text { value: s.clone() }
            }
        }
        Value::Number(n) => match n.as_f64() {
            Some(d) if d.is_finite() => RbDataTableCellValue::Number { value: d },
            _ => RbDataTableCellValue::Empty,
        },
        Value::Bool(b) => RbDataTableCellValue::Bool { value: *b },
        Value::Null => RbDataTableCellValue::Empty,
        other => RbDataTableCellValue::Text {
            value: other.to_string(),
        },
    }
}

fn parse_csv(text: &str) -> Result<RbDataTableSpec, RbError> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return Err(RbError::invalid(
            "CSV datatable needs a header line and at least one data row.",
        ));
    }

    let header_cells: Vec<String> = split_csv_line(lines[0])
        .into_iter()
        .map(|c| trim(&c).to_string())
        .collect();
    if header_cells.len() < 2 || header_cells.iter().any(|h| h.is_empty()) {
        return Err(RbError::invalid(
            "CSV datatable header needs at least 2 named columns.",
        ));
    }

    let columns: Vec<RbDataTableColumn> = header_cells
        .into_iter()
        .map(|h| RbDataTableColumn {
            key: h.clone(),
            label: h,
            column_type: RbDataTableColumnType::Text,
            currency_symbol: "$".to_string(),
        })
        .collect();

    let mut rows = Vec::new();
    for line in lines.iter().skip(1).take(500) {
        let vals = split_csv_line(line);
        let mut cells = Vec::with_capacity(columns.len());
        for (i, col) in columns.iter().enumerate() {
            let raw = vals.get(i).map(|s| trim(s)).unwrap_or("");
            let value = if raw.is_empty() {
                RbDataTableCellValue::Empty
            } else if let Ok(d) = raw.parse::<f64>()
                && d.is_finite()
            {
                RbDataTableCellValue::Number { value: d }
            } else {
                RbDataTableCellValue::Text {
                    value: raw.to_string(),
                }
            };
            cells.push(RbDataTableCell {
                key: col.key.clone(),
                value,
            });
        }
        rows.push(RbDataTableRow { cells });
    }

    Ok(RbDataTableSpec {
        title: None,
        subtitle: None,
        columns,
        rows,
    })
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                current.push('"');
                i += 2;
                continue;
            }
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if ch == ',' && !in_quotes {
            cells.push(std::mem::take(&mut current));
            i += 1;
            continue;
        }
        current.push(ch);
        i += 1;
    }
    cells.push(current);
    cells
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_object_with_typed_columns() {
        let json = r#"{
            "title": "Services",
            "subtitle": "Prod",
            "columns": [
                {"key": "name", "label": "Service", "type": "text"},
                {"key": "cost", "label": "Monthly", "type": "currency", "currency": "€"},
                {"key": "p95", "label": "p95", "type": "duration"},
                {"key": "state", "label": "Status", "type": "status"},
                "notes"
            ],
            "rows": [
                {"name": "API", "cost": 120.5, "p95": 45, "state": "healthy", "notes": true},
                {"name": "Worker", "cost": 35, "p95": 1800, "state": "", "notes": null}
            ]
        }"#;
        let spec = parse(json).expect("valid datatable");
        assert_eq!(spec.title.as_deref(), Some("Services"));
        assert_eq!(spec.subtitle.as_deref(), Some("Prod"));
        assert_eq!(spec.columns.len(), 5);
        assert_eq!(spec.columns[1].column_type, RbDataTableColumnType::Currency);
        assert_eq!(spec.columns[1].currency_symbol, "€");
        assert_eq!(spec.columns[4].key, "notes");
        assert_eq!(spec.rows.len(), 2);
        assert_eq!(
            spec.rows[0].cells[1].value,
            RbDataTableCellValue::Number { value: 120.5 }
        );
        assert_eq!(
            spec.rows[0].cells[4].value,
            RbDataTableCellValue::Bool { value: true }
        );
        assert_eq!(spec.rows[1].cells[3].value, RbDataTableCellValue::Empty);
        assert_eq!(spec.rows[1].cells[4].value, RbDataTableCellValue::Empty);
    }

    #[test]
    fn parses_json_root_array_and_array_rows() {
        let arr_of_objs = r#"[{"b": 2, "a": "x"}]"#;
        let spec = parse(arr_of_objs).expect("valid array of objects");
        assert_eq!(spec.columns[0].key, "a");
        assert_eq!(spec.columns[1].key, "b");

        let obj_with_arr_rows = r#"{"columns":["k1","k2"],"rows":[["v1", 42], ["only_one"]]}"#;
        let spec2 = parse(obj_with_arr_rows).expect("valid array rows");
        assert_eq!(spec2.rows[0].cells.len(), 2);
        assert_eq!(spec2.rows[1].cells.len(), 1);
    }

    #[test]
    fn parses_csv_with_quotes_escapes_and_numbers() {
        let csv = "Name,Score,Note\r\n\"Alpha, Inc\",10,\"He said \"\"hi\"\"\"\r\nBeta,,plain";
        let spec = parse(csv).expect("valid csv");
        assert_eq!(spec.columns.len(), 3);
        assert_eq!(spec.rows.len(), 2);
        assert_eq!(
            spec.rows[0].cells[0].value,
            RbDataTableCellValue::Text {
                value: "Alpha, Inc".to_string()
            }
        );
        assert_eq!(
            spec.rows[0].cells[1].value,
            RbDataTableCellValue::Number { value: 10.0 }
        );
        assert_eq!(
            spec.rows[0].cells[2].value,
            RbDataTableCellValue::Text {
                value: "He said \"hi\"".to_string()
            }
        );
        assert_eq!(spec.rows[1].cells[1].value, RbDataTableCellValue::Empty);
    }

    #[test]
    fn rejects_invalid_inputs_with_exact_messages() {
        assert_eq!(
            parse("   ").unwrap_err(),
            RbError::invalid("Data table block is empty.")
        );
        assert_eq!(
            parse("{bad").unwrap_err(),
            RbError::invalid("This datatable block isn't valid JSON.")
        );
        assert_eq!(
            parse(r#"{"columns":[{}],"rows":[{}]}"#).unwrap_err(),
            RbError::invalid("Column 1 needs a key or label.")
        );
        assert_eq!(
            parse(r#"{"rows":[]}"#).unwrap_err(),
            RbError::invalid("A datatable needs 1 to 24 columns.")
        );
        assert_eq!(
            parse(r#"{"columns":["a"],"rows":[]}"#).unwrap_err(),
            RbError::invalid("A datatable needs 1 to 500 rows.")
        );
        assert_eq!(
            parse(r#"{"columns":["a"],"rows":[42]}"#).unwrap_err(),
            RbError::invalid("Each datatable row must be a JSON object or array.")
        );
        assert_eq!(
            parse("only one line").unwrap_err(),
            RbError::invalid("CSV datatable needs a header line and at least one data row.")
        );
        assert_eq!(
            parse("SingleCol\nval").unwrap_err(),
            RbError::invalid("CSV datatable header needs at least 2 named columns.")
        );
    }

    fn col(key: &str, ty: RbDataTableColumnType) -> RbDataTableColumn {
        RbDataTableColumn {
            key: key.into(),
            label: key.to_uppercase(),
            column_type: ty,
            currency_symbol: "$".into(),
        }
    }

    fn num(n: f64) -> RbDataTableCellValue {
        RbDataTableCellValue::Number { value: n }
    }

    #[test]
    fn formats_cells_by_column_type() {
        let f = |n, t| rb_data_cell_formatted(num(n), col("c", t));
        assert_eq!(f(-12.5, RbDataTableColumnType::Currency), "-$12.50");
        assert_eq!(f(1234.0, RbDataTableColumnType::Currency), "$1234.00");
        assert_eq!(f(0.25, RbDataTableColumnType::Percent), "25%");
        assert_eq!(f(1.0, RbDataTableColumnType::Percent), "1%");
        assert_eq!(f(42.0, RbDataTableColumnType::Percent), "42%");
        assert_eq!(f(90_000.0, RbDataTableColumnType::Duration), "1.5m");
        assert_eq!(f(2_500.0, RbDataTableColumnType::Duration), "2.50s");
        assert_eq!(f(12.4, RbDataTableColumnType::Duration), "12ms");
        assert_eq!(f(1500.0, RbDataTableColumnType::Number), "1.5K");
        let text = |s: &str| {
            rb_data_cell_formatted(
                RbDataTableCellValue::Text { value: s.into() },
                col("c", RbDataTableColumnType::Text),
            )
        };
        assert_eq!(text(""), "—");
        assert_eq!(text("hi"), "hi");
        assert_eq!(
            rb_data_cell_formatted(
                RbDataTableCellValue::Empty,
                col("c", RbDataTableColumnType::Text)
            ),
            "—"
        );
        assert_eq!(
            rb_data_cell_formatted(
                RbDataTableCellValue::Bool { value: true },
                col("c", RbDataTableColumnType::Text)
            ),
            "Yes"
        );
    }

    #[test]
    fn sort_number_strips_symbols() {
        let t = |s: &str| rb_data_cell_sort_number(RbDataTableCellValue::Text { value: s.into() });
        assert_eq!(t(" $1,200 "), Some(1200.0));
        assert_eq!(t("45%"), Some(45.0));
        assert_eq!(t("abc"), None);
        assert_eq!(
            rb_data_cell_sort_number(RbDataTableCellValue::Bool { value: true }),
            Some(1.0)
        );
        assert_eq!(rb_data_cell_sort_number(RbDataTableCellValue::Empty), None);
    }

    #[test]
    fn view_filters_and_csv_quotes() {
        let spec = parse_rb_data_table(
            r#"{"columns":["name","cost"],"rows":[{"name":"Alpha, Inc","cost":3},{"name":"Beta","cost":10}]}"#
                .into(),
        )
        .unwrap();
        let all = rb_data_table_view(spec.clone(), "".into(), Some("cost".into()));
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].sort_number, Some(10.0));
        let hit = rb_data_table_view(spec.clone(), " BETA ".into(), None);
        assert_eq!(hit.len(), 1);
        assert_eq!(
            rb_data_table_csv(spec),
            "name,cost\n\"Alpha, Inc\",3\nBeta,10"
        );
    }
}
