//! Port of `server/internal/sheets/formula_types.go`.
//!
//! The workbook model, evaluated output types, A1 reference helpers and the
//! internal value model the formula evaluator works on.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Error codes returned by formula evaluation.
pub const ERR_DIV_ZERO: &str = "#DIV/0!";
pub const ERR_REF: &str = "#REF!";
pub const ERR_VALUE: &str = "#VALUE!";
pub const ERR_NAME: &str = "#NAME?";
pub const ERR_NA: &str = "#N/A";
pub const ERR_CIRC: &str = "#CIRC!";
pub const ERR_NUM: &str = "#NUM!";

pub(crate) fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

/// Go decodes JSON `null` into a nil map/slice; serde needs it spelled out.
pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// The persistent spreadsheet workbook model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workbook {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub title: String,
    pub description: String,
    #[serde(deserialize_with = "null_default")]
    pub sheets: Vec<Sheet>,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A single worksheet inside a workbook.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Sheet {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub cells: BTreeMap<String, Cell>,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub column_widths: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub frozen_rows: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub frozen_cols: i64,
}

/// The raw user/agent input and optional display formatting of a cell.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Cell {
    #[serde(default)]
    pub raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CellFormat>,
}

/// Display formatting and visual styling for a cell.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CellFormat {
    /// auto|number|currency|percent|date|text
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<i64>,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub currency: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    /// left|center|right
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub align: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub bg_color: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub text_color: String,
}

/// The computed output of a single cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedCell {
    pub raw: String,
    pub value: Value,
    pub display: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CellFormat>,
}

/// A worksheet with all cells evaluated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluatedSheet {
    pub id: String,
    pub name: String,
    pub cells: BTreeMap<String, EvaluatedCell>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub column_widths: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub frozen_rows: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub frozen_cols: i64,
    pub row_count: i64,
    pub col_count: i64,
}

/// Evaluated worksheets for a workbook.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EvaluatedWorkbook {
    pub sheets: Vec<EvaluatedSheet>,
}

// --- A1 Reference Helpers ---

/// Converts an Excel column label (e.g. "A", "Z", "AA") to a 1-based index.
pub fn col_to_index(col: &str) -> Option<i64> {
    if col.is_empty() {
        return None;
    }
    let mut idx: i64 = 0;
    for c in col.bytes() {
        let c = c.to_ascii_uppercase();
        if !c.is_ascii_uppercase() {
            return None;
        }
        idx = idx * 26 + i64::from(c - b'A' + 1);
        if idx > 16384 {
            return None;
        }
    }
    (idx > 0).then_some(idx)
}

/// Converts a 1-based column index to an Excel column label (1 -> "A", 27 -> "AA").
pub fn index_to_col(col: i64) -> String {
    if col <= 0 {
        return String::new();
    }
    let mut col = col;
    let mut out = Vec::new();
    while col > 0 {
        col -= 1;
        out.push(b'A' + (col % 26) as u8);
        col /= 26;
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses an A1-style reference (allowing optional `$` anchors like "$A$1")
/// into 1-based (col, row).
pub fn parse_cell_ref(reference: &str) -> Option<(i64, i64)> {
    let s = reference.trim().as_bytes();
    if s.is_empty() {
        return None;
    }
    let mut i = 0;
    if s[i] == b'$' {
        i += 1;
    }
    let col_start = i;
    while i < s.len() && s[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == col_start {
        return None;
    }
    let col_str = std::str::from_utf8(&s[col_start..i]).ok()?;
    if i < s.len() && s[i] == b'$' {
        i += 1;
    }
    let row_start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if i == row_start || i != s.len() {
        return None;
    }
    let c = col_to_index(col_str)?;
    let r: i64 = std::str::from_utf8(&s[row_start..]).ok()?.parse().ok()?;
    if r <= 0 || r > 1_048_576 {
        return None;
    }
    Some((c, r))
}

/// Formats 1-based (col, row) as canonical A1 notation (e.g. "B3").
pub fn format_cell_ref(col: i64, row: i64) -> String {
    format!("{}{}", index_to_col(col), row)
}

/// Converts any valid A1 reference (like "$b$3" or "a1") to canonical "B3"/"A1".
pub fn normalize_cell_ref(reference: &str) -> Option<String> {
    let (c, r) = parse_cell_ref(reference)?;
    Some(format_cell_ref(c, r))
}

// --- Internal Value Model ---

/// An evaluated value. Ranges hold `rows[row][col]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Val {
    #[default]
    Empty,
    Number(f64),
    Str(String),
    Bool(bool),
    Error(&'static str),
    Range(Vec<Vec<Val>>),
}

pub(crate) fn clean_zero(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n }
}

pub(crate) fn num_val(n: f64) -> Val {
    Val::Number(clean_zero(n))
}

pub(crate) fn str_val(s: impl Into<String>) -> Val {
    Val::Str(s.into())
}

pub(crate) fn err_val(code: &'static str) -> Val {
    Val::Error(code)
}

impl Val {
    pub(crate) fn is_error(&self) -> bool {
        matches!(self, Val::Error(_))
    }

    /// The single cell of a 1x1 range.
    fn single(&self) -> Option<&Val> {
        match self {
            Val::Range(rows) if rows.len() == 1 && rows[0].len() == 1 => Some(&rows[0][0]),
            _ => None,
        }
    }

    pub(crate) fn to_number(&self) -> Result<f64, &'static str> {
        match self {
            Val::Empty => Ok(0.0),
            Val::Number(n) => Ok(*n),
            Val::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Val::Str(s) => {
                let s = s.trim();
                if s.is_empty() {
                    return Ok(0.0);
                }
                match parse_numeric_literal(s) {
                    Some((n, _)) => Ok(n),
                    None => Err(ERR_VALUE),
                }
            }
            Val::Error(code) => Err(code),
            Val::Range(_) => match self.single() {
                Some(v) => v.to_number(),
                None => Err(ERR_VALUE),
            },
        }
    }

    pub(crate) fn to_bool(&self) -> Result<bool, &'static str> {
        match self {
            Val::Empty => Ok(false),
            Val::Bool(b) => Ok(*b),
            Val::Number(n) => Ok(*n != 0.0),
            Val::Str(s) => match s.trim().to_uppercase().as_str() {
                "TRUE" => Ok(true),
                "FALSE" => Ok(false),
                _ => Err(ERR_VALUE),
            },
            Val::Error(code) => Err(code),
            Val::Range(_) => match self.single() {
                Some(v) => v.to_bool(),
                None => Err(ERR_VALUE),
            },
        }
    }

    pub(crate) fn to_str(&self) -> Result<String, &'static str> {
        match self {
            Val::Empty => Ok(String::new()),
            Val::Str(s) => Ok(s.clone()),
            Val::Number(n) => Ok(format_float(clean_zero(*n))),
            Val::Bool(b) => Ok(if *b { "TRUE" } else { "FALSE" }.to_string()),
            Val::Error(code) => Err(code),
            Val::Range(_) => match self.single() {
                Some(v) => v.to_str(),
                None => Err(ERR_VALUE),
            },
        }
    }

    pub(crate) fn to_any(&self) -> Value {
        match self {
            Val::Empty | Val::Error(_) => Value::Null,
            Val::Number(n) => number_json(clean_zero(*n)),
            Val::Str(s) => Value::String(s.clone()),
            Val::Bool(b) => Value::Bool(*b),
            Val::Range(_) => match self.single() {
                Some(v) => v.to_any(),
                None => Value::Null,
            },
        }
    }
}

/// Go `strconv.FormatFloat(n, 'f', -1, 64)`: the shortest decimal that
/// round-trips, never in exponent form.
pub(crate) fn format_float(n: f64) -> String {
    format!("{n}")
}

/// A JSON number the way Go marshals a `float64`: whole values without a
/// fractional part.
pub(crate) fn number_json(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return Value::from(n as i64);
    }
    serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
}

/// Go `strconv.ParseFloat` limited to finite values.
pub(crate) fn parse_finite(s: &str) -> Option<f64> {
    let n: f64 = s.parse().ok()?;
    n.is_finite().then_some(n)
}

#[allow(clippy::expect_used)]
static COMMA_NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[+-]?\d{1,3}(,\d{3})+(\.\d+)?$").expect("comma number regex"));

/// Parses plain numbers, comma-separated numbers, currency-prefixed numbers,
/// and percentage literals (e.g. "12.5%" -> 0.125). The second value is the
/// implied display kind: "percent", "currency:<symbol>" or "".
pub(crate) fn parse_numeric_literal(raw: &str) -> Option<(f64, &'static str)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Percent literal: "12.5%" or "-5%"
    if let Some(inner) = s.strip_suffix('%') {
        let inner = inner.trim().replace(',', "");
        return parse_finite(&inner).map(|n| (n / 100.0, "percent"));
    }
    // Currency literal: "$1,234.56" or "-$1,234.56"
    let mut neg = false;
    let mut check = s;
    if let Some(rest) = check.strip_prefix('-') {
        neg = true;
        check = rest.trim();
    }
    for (sym, kind) in [
        ("$", "currency:$"),
        ("€", "currency:€"),
        ("£", "currency:£"),
        ("¥", "currency:¥"),
    ] {
        if let Some(rest) = check.strip_prefix(sym) {
            let inner = rest.trim().replace(',', "");
            return parse_finite(&inner).map(|n| (if neg { -n } else { n }, kind));
        }
    }
    // Plain or comma-separated number
    let mut cleaned = s.to_string();
    if cleaned.contains(',') {
        // Validate standard thousands grouping so things like "1,2" aren't misparsed
        if !COMMA_NUMBER_RE.is_match(&cleaned) {
            return None;
        }
        cleaned = cleaned.replace(',', "");
    }
    parse_finite(&cleaned).map(|n| (n, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_conversions_round_trip() {
        assert_eq!(col_to_index("A"), Some(1));
        assert_eq!(col_to_index("aa"), Some(27));
        assert_eq!(col_to_index("XFD"), Some(16384));
        assert_eq!(col_to_index("XFE"), None);
        assert_eq!(col_to_index(""), None);
        assert_eq!(index_to_col(27), "AA");
        assert_eq!(index_to_col(0), "");
        assert_eq!(index_to_col(16384), "XFD");
    }

    #[test]
    fn cell_refs_normalize() {
        assert_eq!(parse_cell_ref("$b$3"), Some((2, 3)));
        assert_eq!(normalize_cell_ref("a1").as_deref(), Some("A1"));
        assert_eq!(parse_cell_ref("A0"), None);
        assert_eq!(parse_cell_ref("A1048577"), None);
        assert_eq!(parse_cell_ref("1A"), None);
        assert_eq!(parse_cell_ref("A1B"), None);
    }

    #[test]
    fn numeric_literals_carry_implied_kinds() {
        assert_eq!(parse_numeric_literal("12.5%"), Some((0.125, "percent")));
        assert_eq!(
            parse_numeric_literal("-$1,234.50"),
            Some((-1234.5, "currency:$"))
        );
        assert_eq!(parse_numeric_literal("1,234"), Some((1234.0, "")));
        assert_eq!(parse_numeric_literal("1,2"), None);
        assert_eq!(parse_numeric_literal("inf"), None);
        assert_eq!(parse_numeric_literal("abc"), None);
    }
}
