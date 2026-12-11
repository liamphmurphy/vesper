//! Pure spreadsheet grid, A1 reference, selection, filename, and CSV logic (`sheets.*`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeShCoord {
    pub col: i64,
    pub row: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeShGridDims {
    pub cols: i64,
    pub rows: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeShCsvCell {
    pub display: String,
    pub error: Option<String>,
}

#[uniffi::export]
pub fn pe_sh_is_formula(raw: String) -> bool {
    is_formula(&raw)
}

#[uniffi::export]
pub fn pe_sh_column_label(index: i64) -> String {
    column_label(index)
}

#[uniffi::export]
pub fn pe_sh_column_index(label: String) -> Option<i64> {
    column_index(&label)
}

#[uniffi::export]
pub fn pe_sh_cell_ref(col: i64, row: i64) -> String {
    cell_ref(col, row)
}

#[uniffi::export]
pub fn pe_sh_parse_cell_ref(cell_ref: String) -> Option<PeShCoord> {
    parse_cell_ref(&cell_ref).map(|(col, row)| PeShCoord { col, row })
}

#[uniffi::export]
pub fn pe_sh_grid_dimensions(cell_keys: Vec<String>, min_cols: i64, min_rows: i64) -> PeShGridDims {
    let (cols, rows) = grid_dimensions(&cell_keys, min_cols, min_rows);
    PeShGridDims { cols, rows }
}

#[uniffi::export]
pub fn pe_sh_move_selection(
    from_ref: String,
    dx: i64,
    dy: i64,
    max_cols: i64,
    max_rows: i64,
) -> String {
    move_selection(&from_ref, dx, dy, max_cols, max_rows)
}

#[uniffi::export]
pub fn pe_sh_sanitize_export_filename(title: String, sheet_name: String) -> String {
    sanitize_export_filename(&title, &sheet_name)
}

#[uniffi::export]
pub fn pe_sh_format_csv(cells: HashMap<String, PeShCsvCell>) -> String {
    let mapped: HashMap<String, (String, Option<String>)> = cells
        .into_iter()
        .map(|(k, v)| (k, (v.display, v.error)))
        .collect();
    format_csv(&mapped)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "sheets.column_label" => {
            #[derive(Deserialize)]
            struct Req {
                index: i64,
            }
            #[derive(Serialize)]
            struct Res {
                label: String,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                label: column_label(req.index),
            })
        }
        "sheets.column_index" => {
            #[derive(Deserialize)]
            struct Req {
                label: String,
            }
            #[derive(Serialize)]
            struct Res {
                index: Option<i64>,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                index: column_index(&req.label),
            })
        }
        "sheets.cell_ref" => {
            #[derive(Deserialize)]
            struct Req {
                col: i64,
                row: i64,
            }
            #[derive(Serialize)]
            struct Res {
                #[serde(rename = "ref")]
                cell_ref: String,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                cell_ref: cell_ref(req.col, req.row),
            })
        }
        "sheets.parse_cell_ref" => {
            #[derive(Deserialize)]
            struct Req {
                #[serde(rename = "ref")]
                cell_ref: String,
            }
            #[derive(Serialize)]
            struct Coord {
                col: i64,
                row: i64,
            }
            #[derive(Serialize)]
            struct Res {
                parsed: Option<Coord>,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let parsed = parse_cell_ref(&req.cell_ref).map(|(col, row)| Coord { col, row });
            to_json(&Res { parsed })
        }
        "sheets.grid_dimensions" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Req {
                #[serde(default)]
                cell_keys: Vec<String>,
                #[serde(default = "default_min_cols")]
                min_cols: i64,
                #[serde(default = "default_min_rows")]
                min_rows: i64,
            }
            #[derive(Serialize)]
            struct Res {
                cols: i64,
                rows: i64,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let (cols, rows) = grid_dimensions(&req.cell_keys, req.min_cols, req.min_rows);
            to_json(&Res { cols, rows })
        }
        "sheets.move_selection" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Req {
                from: String,
                dx: i64,
                dy: i64,
                max_cols: i64,
                max_rows: i64,
            }
            #[derive(Serialize)]
            struct Res {
                #[serde(rename = "ref")]
                cell_ref: String,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                cell_ref: move_selection(&req.from, req.dx, req.dy, req.max_cols, req.max_rows),
            })
        }
        "sheets.sanitize_export_filename" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Req {
                title: String,
                sheet_name: String,
            }
            #[derive(Serialize)]
            struct Res {
                filename: String,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                filename: sanitize_export_filename(&req.title, &req.sheet_name),
            })
        }
        "sheets.format_csv" => {
            #[derive(Deserialize)]
            struct CsvCell {
                #[serde(default)]
                display: String,
                #[serde(default)]
                error: Option<String>,
            }
            #[derive(Deserialize)]
            struct Req {
                #[serde(default)]
                cells: HashMap<String, CsvCell>,
            }
            #[derive(Serialize)]
            struct Res {
                csv: String,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let mapped: HashMap<String, (String, Option<String>)> = req
                .cells
                .into_iter()
                .map(|(k, v)| (k, (v.display, v.error)))
                .collect();
            to_json(&Res {
                csv: format_csv(&mapped),
            })
        }
        "sheets.is_formula" => {
            #[derive(Deserialize)]
            struct Req {
                raw: String,
            }
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Res {
                is_formula: bool,
            }
            let req: Req = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            to_json(&Res {
                is_formula: is_formula(&req.raw),
            })
        }
        _ => Err(format!("unknown sheets op: {op}")),
    }
}

fn default_min_cols() -> i64 {
    12
}

fn default_min_rows() -> i64 {
    30
}

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

/// Converts a 0-based column index to an Excel column label (`0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`).
pub fn column_label(index: i64) -> String {
    if index < 0 {
        return String::new();
    }
    let mut n = match index.checked_add(1) {
        Some(v) => v,
        None => return String::new(),
    };
    let mut chars: Vec<char> = Vec::new();
    while n > 0 {
        n -= 1;
        let rem = (n % 26) as u8;
        chars.push((b'A' + rem) as char);
        n /= 26;
    }
    chars.into_iter().rev().collect()
}

/// Converts an Excel column label (`"A" -> 0`, `"Z" -> 25`, `"AA" -> 26`) to a 0-based index.
pub fn column_index(label: &str) -> Option<i64> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut one_based: i64 = 0;
    for &byte in trimmed.as_bytes() {
        let upper = if byte.is_ascii_lowercase() {
            byte - 32
        } else if byte.is_ascii_uppercase() {
            byte
        } else {
            return None;
        };
        one_based = one_based
            .saturating_mul(26)
            .saturating_add(i64::from(upper - b'A' + 1));
        if one_based > 16_384 {
            return None;
        }
    }
    if one_based > 0 {
        Some(one_based - 1)
    } else {
        None
    }
}

/// Formats a 0-based column index and 1-based row number as canonical A1 notation (e.g. `"B4"`).
pub fn cell_ref(col: i64, row: i64) -> String {
    let safe_col = col.max(0);
    let safe_row = row.max(1);
    format!("{}{}", column_label(safe_col), safe_row)
}

/// Parses an A1-style reference (allowing optional `$` anchors like `"$B$4"`) into 0-based `col` and 1-based `row`.
pub fn parse_cell_ref(input: &str) -> Option<(i64, i64)> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let col_start = i;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_alphabetic() {
            i += 1;
        } else {
            break;
        }
    }
    if i == col_start {
        return None;
    }
    let col_str = s.get(col_start..i)?;

    if bytes.get(i) == Some(&b'$') {
        i += 1;
    }
    let row_start = i;
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    if i == row_start || i != bytes.len() {
        return None;
    }
    let row_str = s.get(row_start..i)?;

    let col = column_index(col_str)?;
    let row = row_str.parse::<i64>().ok()?;
    if !(1..=1_048_576).contains(&row) {
        return None;
    }
    Some((col, row))
}

/// Computes grid dimensions `(cols, rows)` large enough to fit all populated cell keys,
/// bounded below by `min_cols` and `min_rows`.
pub fn grid_dimensions(cell_keys: &[String], min_cols: i64, min_rows: i64) -> (i64, i64) {
    let mut cols = min_cols.max(1);
    let mut rows = min_rows.max(1);
    for key in cell_keys {
        if let Some((col, row)) = parse_cell_ref(key) {
            cols = cols.max(col.saturating_add(1));
            rows = rows.max(row);
        }
    }
    (cols, rows)
}

/// Moves a cell selection by `(dx, dy)` columns/rows, clamping within `[0, max_cols - 1]` and `[1, max_rows]`.
pub fn move_selection(from: &str, dx: i64, dy: i64, max_cols: i64, max_rows: i64) -> String {
    let safe_max_cols = max_cols.max(1);
    let safe_max_rows = max_rows.max(1);
    let Some((col, row)) = parse_cell_ref(from) else {
        return "A1".to_string();
    };
    let next_col = col.saturating_add(dx).clamp(0, safe_max_cols - 1);
    let next_row = row.saturating_add(dy).clamp(1, safe_max_rows);
    cell_ref(next_col, next_row)
}

/// Produces a safe `.csv` filename from workbook title and active sheet name.
pub fn sanitize_export_filename(title: &str, sheet_name: &str) -> String {
    let parts: Vec<&str> = [title, sheet_name]
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let combined = parts.join("-");
    let mut out = String::new();
    let mut last_was_dash = false;
    for ch in combined.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            last_was_dash = false;
        } else if !last_was_dash && !out.is_empty() {
            out.push('-');
            last_was_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    let base = if out.is_empty() {
        "sheet".to_string()
    } else {
        out
    };
    if base.to_ascii_lowercase().ends_with(".csv") {
        base
    } else {
        format!("{base}.csv")
    }
}

/// Formats evaluated cells (`ref -> (display, error)`) as RFC 4180 CSV text.
pub fn format_csv(cells: &HashMap<String, (String, Option<String>)>) -> String {
    let mut max_col: i64 = -1;
    let mut max_row: i64 = 0;
    for key in cells.keys() {
        if let Some((col, row)) = parse_cell_ref(key) {
            max_col = max_col.max(col);
            max_row = max_row.max(row);
        }
    }
    if max_col < 0 || max_row < 1 {
        return String::new();
    }

    let mut lines: Vec<String> = Vec::with_capacity(max_row as usize);
    for row in 1..=max_row {
        let mut fields: Vec<String> = Vec::with_capacity((max_col + 1) as usize);
        for col in 0..=max_col {
            let r = cell_ref(col, row);
            let text = cells
                .get(&r)
                .map(|(display, error)| error.as_deref().unwrap_or(display.as_str()))
                .unwrap_or("");
            fields.push(escape_csv_field(text));
        }
        lines.push(fields.join(","));
    }
    let mut csv = lines.join("\n");
    csv.push('\n');
    csv
}

fn escape_csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        let escaped = value.replace('"', "\"\"");
        format!("\"{escaped}\"")
    } else {
        value.to_string()
    }
}

/// Returns true when raw cell input begins with `=` after horizontal whitespace.
pub fn is_formula(raw: &str) -> bool {
    raw.trim_start_matches(|c: char| c.is_whitespace() && !matches!(c, '\n' | '\r'))
        .starts_with('=')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_label_and_index_round_trip() {
        assert_eq!(column_label(0), "A");
        assert_eq!(column_label(25), "Z");
        assert_eq!(column_label(26), "AA");
        assert_eq!(column_label(27), "AB");
        assert_eq!(column_label(51), "AZ");
        assert_eq!(column_label(52), "BA");
        assert_eq!(column_label(701), "ZZ");
        assert_eq!(column_label(702), "AAA");
        assert_eq!(column_label(-1), "");

        assert_eq!(column_index("A"), Some(0));
        assert_eq!(column_index("z"), Some(25));
        assert_eq!(column_index("AA"), Some(26));
        assert_eq!(column_index("aa"), Some(26));
        assert_eq!(column_index("ZZ"), Some(701));
        assert_eq!(column_index("AAA"), Some(702));
        assert_eq!(column_index("XFD"), Some(16_383));
        assert_eq!(column_index("XFE"), None);
        assert_eq!(column_index(""), None);
        assert_eq!(column_index("A1"), None);
        assert_eq!(column_index("123"), None);
        assert_eq!(column_index("ZZZZ"), None);
    }

    #[test]
    fn cell_ref_format_and_parse_edge_cases() {
        assert_eq!(cell_ref(0, 1), "A1");
        assert_eq!(cell_ref(25, 10), "Z10");
        assert_eq!(cell_ref(26, 5), "AA5");
        assert_eq!(cell_ref(-3, 0), "A1");

        assert_eq!(parse_cell_ref("A1"), Some((0, 1)));
        assert_eq!(parse_cell_ref(" $aa$42 "), Some((26, 42)));
        assert_eq!(parse_cell_ref("$B12"), Some((1, 12)));
        assert_eq!(parse_cell_ref("B$12"), Some((1, 12)));
        assert_eq!(parse_cell_ref("XFD1048576"), Some((16_383, 1_048_576)));
        assert_eq!(parse_cell_ref("A1048577"), None);
        assert_eq!(parse_cell_ref(""), None);
        assert_eq!(parse_cell_ref("A0"), None);
        assert_eq!(parse_cell_ref("1A"), None);
        assert_eq!(parse_cell_ref("A1:B2"), None);
        assert_eq!(parse_cell_ref("$"), None);
    }

    #[test]
    fn grid_dimensions_and_selection_clamping() {
        assert_eq!(grid_dimensions(&[], 12, 30), (12, 30));
        let keys = vec!["A1".to_string(), "P40".to_string(), "bad".to_string()];
        assert_eq!(grid_dimensions(&keys, 12, 30), (16, 40));

        assert_eq!(move_selection("A1", -1, -1, 12, 30), "A1");
        assert_eq!(move_selection("A1", 1, 2, 12, 30), "B3");
        assert_eq!(move_selection("L30", 5, 5, 12, 30), "L30");
        assert_eq!(move_selection("C5", -1, -1, 12, 30), "B4");
        assert_eq!(move_selection("invalid", 1, 1, 12, 30), "A1");
    }

    #[test]
    fn sanitize_filename_and_csv_escaping() {
        assert_eq!(
            sanitize_export_filename("Q4 Budget / 2026", "Summary"),
            "Q4-Budget-2026-Summary.csv"
        );
        assert_eq!(sanitize_export_filename("   ", ""), "sheet.csv");
        assert_eq!(
            sanitize_export_filename("Report", "Sheet_1"),
            "Report-Sheet_1.csv"
        );

        let mut cells = HashMap::new();
        cells.insert("A1".to_string(), ("Item".to_string(), None));
        cells.insert("B1".to_string(), ("Notes, \"Quoted\"".to_string(), None));
        cells.insert("A2".to_string(), ("Total".to_string(), None));
        cells.insert(
            "B2".to_string(),
            (String::new(), Some("#DIV/0!".to_string())),
        );
        assert_eq!(
            format_csv(&cells),
            "Item,\"Notes, \"\"Quoted\"\"\"\nTotal,#DIV/0!\n"
        );

        let mut newline_cells = HashMap::new();
        newline_cells.insert("A1".to_string(), ("line1\nline2".to_string(), None));
        assert_eq!(format_csv(&newline_cells), "\"line1\nline2\"\n");

        assert_eq!(format_csv(&HashMap::new()), "");
    }

    #[test]
    fn dispatch_ops_work() {
        let res = dispatch("sheets.column_label", r#"{"index":26}"#).unwrap();
        assert_eq!(res, r#"{"label":"AA"}"#);

        let res = dispatch("sheets.parse_cell_ref", r#"{"ref":"$B$4"}"#).unwrap();
        assert!(res.contains(r#""col":1"#));
        assert!(res.contains(r#""row":4"#));

        let res = dispatch("sheets.is_formula", r#"{"raw":"  =SUM(A1:A2)"}"#).unwrap();
        assert_eq!(res, r#"{"isFormula":true}"#);
    }
}
