//! Port of `server/internal/sheets/formula_format.go`.
//!
//! Display formatting, CSV import/export and sheet id generation.

use chrono::{DateTime, Datelike, Duration, NaiveDate};
use serde_json::Value;
use uuid::Uuid;

use super::Cell;
use super::formula_types::{
    CellFormat, EvaluatedSheet, Sheet, Val, clean_zero, format_cell_ref, format_float,
    parse_cell_ref,
};

// --- Display Formatting ---

/// Formats a computed cell value according to an optional [`CellFormat`].
pub fn format_value(v: &Value, format: Option<&CellFormat>) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(true) => "TRUE".to_string(),
        Value::Bool(false) => "FALSE".to_string(),
        Value::String(s) => {
            if format.is_some_and(|f| f.kind == "date")
                && let Some(d) = parse_date_string(s)
            {
                return d.format("%Y-%m-%d").to_string();
            }
            s.clone()
        }
        Value::Number(n) => match n.as_f64() {
            Some(f) => format_number_value(f, format),
            None => n.to_string(),
        },
        other => other.to_string(),
    }
}

fn decimals_of(format: Option<&CellFormat>) -> Option<usize> {
    format
        .and_then(|f| f.decimals)
        .filter(|d| *d >= 0)
        .map(|d| d as usize)
}

fn format_number_value(n: f64, format: Option<&CellFormat>) -> String {
    let n = clean_zero(n);
    let kind = match format {
        Some(f) if !f.kind.is_empty() => f.kind.as_str(),
        _ => "auto",
    };
    match kind {
        "currency" => {
            let dec = decimals_of(format).unwrap_or(2);
            let sym = currency_symbol(format.map_or("", |f| f.currency.as_str()));
            let s = format_with_commas(n.abs(), dec);
            if n < 0.0 {
                format!("-{sym}{s}")
            } else {
                format!("{sym}{s}")
            }
        }
        "percent" => {
            let pct = n * 100.0;
            if let Some(d) = decimals_of(format) {
                return format!("{:.*}%", d, clean_zero(pct));
            }
            // Default: up to 2 decimals, trimming trailing zeros (e.g. 12.5%, 50%, 12.34%)
            let s = format!("{:.2}", clean_zero(pct));
            let s = s.trim_end_matches('0').trim_end_matches('.');
            format!("{s}%")
        }
        "number" => match decimals_of(format) {
            Some(d) => format_with_commas(n, d),
            None => format_auto_commas(n),
        },
        "date" => {
            // Excel serial date (days since 1899-12-30)
            let base = NaiveDate::from_ymd_opt(1899, 12, 30);
            base.and_then(|b| b.checked_add_signed(Duration::days(n.round() as i64)))
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default()
        }
        "text" => format_float(n),
        _ => match decimals_of(format) {
            Some(d) => format_with_commas(n, d),
            None => format_float(n),
        },
    }
}

fn currency_symbol(code: &str) -> String {
    match code.trim().to_uppercase().as_str() {
        "" | "USD" | "$" => "$".to_string(),
        "EUR" | "€" => "€".to_string(),
        "GBP" | "£" => "£".to_string(),
        "JPY" | "¥" => "¥".to_string(),
        _ => code.to_string(),
    }
}

fn group_with_commas(raw: &str, neg: bool) -> String {
    let (int_part, frac) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw, None),
    };
    let mut grouped = add_thousands_commas(int_part);
    if let Some(f) = frac {
        grouped.push('.');
        grouped.push_str(f);
    }
    if neg { format!("-{grouped}") } else { grouped }
}

pub(crate) fn format_with_commas(n: f64, decimals: usize) -> String {
    let raw = format!("{:.*}", decimals, n.abs());
    group_with_commas(&raw, n < 0.0)
}

fn format_auto_commas(n: f64) -> String {
    group_with_commas(&format_float(n.abs()), n < 0.0)
}

fn add_thousands_commas(int_part: &str) -> String {
    let n = int_part.len();
    if n <= 3 {
        return int_part.to_string();
    }
    let mut out = String::with_capacity(n + n / 3);
    let rem = n % 3;
    if rem > 0 {
        out.push_str(&int_part[..rem]);
    }
    let mut i = rem;
    while i < n {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&int_part[i..i + 3]);
        i += 3;
    }
    out
}

pub(crate) fn parse_date_string(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    for layout in ["%Y-%m-%d", "%Y/%m/%d", "%m/%d/%Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, layout) {
            return Some(d);
        }
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.naive_local().date())
}

fn pattern_decimals(p: &str) -> usize {
    match p.find('.') {
        Some(idx) => p[idx + 1..]
            .chars()
            .filter(|c| *c == '0' || *c == '#')
            .count(),
        None => 0,
    }
}

pub(crate) fn format_text_pattern(v: &Val, pattern: &str) -> String {
    if let Val::Str(s) = v {
        if let Some(d) = parse_date_string(s)
            && pattern.to_lowercase().contains(['y', 'm', 'd'])
        {
            return format_date_pattern(d, pattern);
        }
        return s.clone();
    }
    let n = match v.to_number() {
        Ok(n) => n,
        Err(_) => return v.to_str().unwrap_or_default(),
    };
    let p = pattern.trim();
    let dec = pattern_decimals(p) as i64;
    if p.ends_with('%') {
        let f = CellFormat {
            kind: "percent".into(),
            decimals: Some(dec),
            ..Default::default()
        };
        return format_value(&super::formula_types::number_json(n), Some(&f));
    }
    for sym in ["$", "€", "£", "¥"] {
        if p.starts_with(sym) {
            let f = CellFormat {
                kind: "currency".into(),
                currency: sym.into(),
                decimals: Some(dec),
                ..Default::default()
            };
            return format_value(&super::formula_types::number_json(n), Some(&f));
        }
    }
    if p.contains(',') {
        return format_with_commas(n, dec as usize);
    }
    format!("{:.*}", dec as usize, clean_zero(n))
}

fn format_date_pattern(d: NaiveDate, pattern: &str) -> String {
    let year = format!("{:04}", d.year());
    let month = format!("{:02}", d.month());
    let day = format!("{:02}", d.day());
    // Mirrors strings.NewReplacer: at each position the first matching old
    // string (in argument order) wins; nothing is re-scanned.
    let pairs = [
        ("YYYY", &year),
        ("yyyy", &year),
        ("MM", &month),
        ("mm", &month),
        ("DD", &day),
        ("dd", &day),
    ];
    let mut out = String::new();
    let mut rest = pattern;
    'outer: while !rest.is_empty() {
        for (old, new) in &pairs {
            if let Some(tail) = rest.strip_prefix(old) {
                out.push_str(new);
                rest = tail;
                continue 'outer;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

// --- CSV Import / Export ---

/// Parses CSV text into a [`Sheet`] with cells populated in A1 coordinates.
pub fn import_csv(name: &str, csv_text: &str) -> Result<Sheet, String> {
    let name = if name.trim().is_empty() {
        "Sheet1"
    } else {
        name
    };
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(csv_text.as_bytes());
    let mut cells = std::collections::BTreeMap::new();
    for (row_idx, rec) in reader.records().enumerate() {
        let rec = rec.map_err(|e| format!("parse csv: {e}"))?;
        for (col_idx, field) in rec.iter().enumerate() {
            if field.is_empty() {
                continue;
            }
            let r = format_cell_ref(col_idx as i64 + 1, row_idx as i64 + 1);
            cells.insert(
                r,
                Cell {
                    raw: field.to_string(),
                    format: None,
                },
            );
        }
    }
    Ok(Sheet {
        id: new_sheet_id(name),
        name: name.trim().to_string(),
        cells,
        ..Default::default()
    })
}

/// Go `encoding/csv` `fieldNeedsQuotes`.
fn csv_field_needs_quotes(field: &str) -> bool {
    if field.is_empty() {
        return false;
    }
    if field == "\\." {
        return true;
    }
    if field.contains([',', '"', '\r', '\n']) {
        return true;
    }
    field.chars().next().is_some_and(char::is_whitespace)
}

pub(crate) fn csv_write_record(out: &mut String, fields: &[String]) {
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if !csv_field_needs_quotes(f) {
            out.push_str(f);
            continue;
        }
        out.push('"');
        out.push_str(&f.replace('"', "\"\""));
        out.push('"');
    }
    out.push('\n');
}

/// Serializes an [`EvaluatedSheet`]'s display values into CSV text.
pub fn export_csv(sheet: &EvaluatedSheet) -> String {
    let (mut max_row, mut max_col) = (sheet.row_count, sheet.col_count);
    for r in sheet.cells.keys() {
        if let Some((c, row)) = parse_cell_ref(r) {
            max_row = max_row.max(row);
            max_col = max_col.max(c);
        }
    }
    if max_row == 0 || max_col == 0 {
        return String::new();
    }
    let mut out = String::new();
    for r in 1..=max_row {
        let row: Vec<String> = (1..=max_col)
            .map(|c| {
                sheet
                    .cells
                    .get(&format_cell_ref(c, r))
                    .map(|cell| cell.display.clone())
                    .unwrap_or_default()
            })
            .collect();
        csv_write_record(&mut out, &row);
    }
    out
}

pub(crate) fn new_sheet_id(name: &str) -> String {
    let mut slug = String::new();
    for r in name.trim().to_lowercase().chars() {
        if r.is_alphabetic() || r.is_numeric() {
            slug.push(r);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        slug = "sheet".to_string();
    }
    if slug.len() > 20 {
        // Go truncates at 20 bytes; keep to a char boundary.
        let mut end = 20;
        while !slug.is_char_boundary(end) {
            end -= 1;
        }
        slug.truncate(end);
    }
    let id = Uuid::new_v4().to_string();
    format!("{slug}-{}", &id[..8])
}
