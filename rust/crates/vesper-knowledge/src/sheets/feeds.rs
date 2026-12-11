//! Port of `server/internal/sheets/feeds.go`.
//!
//! Structured importers (OFX, QIF, PDF statements, JSON paths, CSV), smart
//! import with deduplication and categorization rules, and refreshable data
//! feeds.
//!
//! Differences from Go:
//! - Rows are `BTreeMap`s, so the order Go leaves to map iteration is sorted.
//! - JSON numbers print as integers or as the shortest round-trip float
//!   (Go keeps the original token via `UseNumber`, so `50.00` stays `50.00`
//!   there and becomes `50` here).
//! - PDF text extraction is a port of this file's own content-stream scanner,
//!   not `semantic::pdf_text`: that one targets indexing (hex strings, 64 KiB
//!   clip, different line breaks), this one needs the operator-driven lines
//!   the statement regexp matches.
//! - Go runs the HTTP feed through `httpclient.Service`; here that is the
//!   [`SavedRequestRunner`] stand-in (see `ports.rs`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use flate2::read::ZlibDecoder;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::SheetDataFeed;

use super::formula::evaluate_workbook;
use super::formula_format::new_sheet_id;
use super::formula_types::{
    Cell, CellFormat, Sheet, format_cell_ref, format_float, index_to_col, parse_cell_ref,
};
use super::service::{Service, WorkbookDetail, db, json_err, load_workbook, write_sheets};
use super::shared::{clean_column_list, normalize_amount_string};

/// One imported row: column name to text.
pub type Row = BTreeMap<String, String>;

/// Maps transaction/row text to a deterministic category label.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoryRule {
    #[serde(default)]
    pub pattern: String,
    /// contains|regex|exact
    #[serde(default)]
    pub match_mode: String,
    #[serde(default)]
    pub category: String,
    /// Optional column name; empty checks description/name/payee/memo.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub field: String,
}

/// A refreshable smart data feed attached to a workbook sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataFeed {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub workbook_id: Uuid,
    pub sheet_name: String,
    pub name: String,
    /// csv|ofx|qif|pdf_statement|http_request
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_request_id: Option<Uuid>,
    pub json_path: String,
    pub dedup_columns: Vec<String>,
    pub category_rules: Vec<CategoryRule>,
    pub auto_categorize_local: bool,
    pub schedule_minutes: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: String,
    pub last_error: String,
    pub rows_imported: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Imports CSV, OFX, QIF, or PDF bank statements with dedup and categorization.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportSmartFileInput {
    #[serde(default)]
    pub sheet_name: String,
    /// csv|ofx|qif|pdf_statement
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_base64: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dedup_columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub category_rules: Vec<CategoryRule>,
    #[serde(default)]
    pub auto_categorize_local: bool,
}

/// Summarizes a smart import or feed ingestion run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartImportResult {
    pub workbook: WorkbookDetail,
    pub sheet_name: String,
    pub rows_parsed: usize,
    pub rows_imported: usize,
    pub rows_skipped_dup: usize,
    pub rows_categorized_rule: usize,
    pub rows_categorized_local: usize,
}

/// Creates a saved refreshable data feed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateFeedInput {
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub name: String,
    /// csv|ofx|qif|pdf_statement|http_request
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_request_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub json_path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dedup_columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub category_rules: Vec<CategoryRule>,
    #[serde(default)]
    pub auto_categorize_local: bool,
    #[serde(default)]
    pub schedule_minutes: i32,
}

/// Patches an existing data feed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateFeedInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_request_id: Option<Uuid>,
    #[serde(default)]
    pub clear_http_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedup_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_rules: Option<Vec<CategoryRule>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_categorize_local: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_minutes: Option<i32>,
}

/// The updated feed metadata with its import summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunFeedResult {
    pub feed: DataFeed,
    pub import: SmartImportResult,
}

// --- Structured Importers ---

#[allow(clippy::expect_used)]
static OFX_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<STMTTRN>(.*?)</STMTTRN>").expect("ofx block regex"));
#[allow(clippy::expect_used)]
static OFX_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<([A-Z0-9_]+)>\s*([^<\r\n]+)").expect("ofx tag regex"));
#[allow(clippy::expect_used)]
static OFX_LIST_END_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</BANKTRANLIST>").expect("ofx list end regex"));
#[allow(clippy::expect_used)]
static OFX_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<STMTTRN>").expect("ofx split regex"));

fn cols(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

fn get<'a>(m: &'a Row, k: &str) -> &'a str {
    m.get(k).map_or("", String::as_str)
}

/// Parses both SGML OFX 1.x and XML OFX 2.x statements into normalized rows.
pub fn parse_ofx(data: &str) -> Result<(Vec<Row>, Vec<String>), AppError> {
    if data.trim().is_empty() {
        return Err(AppError::invalid("content", "OFX data is empty"));
    }
    let mut blocks: Vec<&str> = OFX_BLOCK_RE
        .captures_iter(data)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .collect();
    if blocks.is_empty() {
        // SGML OFX may omit </STMTTRN>; blocks are then separated by <STMTTRN>.
        let parts: Vec<&str> = OFX_SPLIT_RE.split(data).collect();
        for p in parts.iter().skip(1) {
            let p = match OFX_LIST_END_RE.find(p) {
                Some(m) => &p[..m.start()],
                None => p,
            };
            blocks.push(p);
        }
    }

    let mut rows = Vec::with_capacity(blocks.len());
    for body in blocks {
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        let mut any = false;
        for m in OFX_TAG_RE.captures_iter(body) {
            any = true;
            let tag = m[1].trim().to_uppercase();
            let val = m[2].trim().to_string();
            if !tag.is_empty() && !val.is_empty() {
                fields.insert(tag, val);
            }
        }
        if !any || fields.is_empty() {
            continue;
        }
        let f = |k: &str| fields.get(k).cloned().unwrap_or_default();
        let mut row = Row::new();
        row.insert("date".into(), normalize_ofx_date(&f("DTPOSTED")));
        row.insert("name".into(), f("NAME"));
        row.insert("memo".into(), f("MEMO"));
        row.insert("amount".into(), normalize_amount_string(&f("TRNAMT")));
        row.insert("type".into(), f("TRNTYPE"));
        row.insert("fitid".into(), f("FITID"));
        if get(&row, "name").is_empty() && !get(&row, "memo").is_empty() {
            let memo = get(&row, "memo").to_string();
            row.insert("name".into(), memo);
        }
        rows.push(row);
    }
    Ok((
        rows,
        cols(&["date", "name", "memo", "amount", "type", "fitid"]),
    ))
}

fn normalize_ofx_date(raw: &str) -> String {
    let s = raw.trim();
    let digits: String = s.chars().take_while(char::is_ascii_digit).take(8).collect();
    if digits.len() == 8 {
        return format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
    }
    s.to_string()
}

/// Parses Quicken Interchange Format records into normalized rows.
pub fn parse_qif(data: &str) -> Result<(Vec<Row>, Vec<String>), AppError> {
    if data.trim().is_empty() {
        return Err(AppError::invalid("content", "QIF data is empty"));
    }
    let year = Utc::now().year();
    let mut rows = Vec::new();
    let mut cur: Row = Row::new();
    let flush = |cur: &mut Row, rows: &mut Vec<Row>| {
        if cur.is_empty() {
            return;
        }
        let mut row = Row::new();
        row.insert("date".into(), normalize_flex_date(get(cur, "date"), year));
        row.insert("payee".into(), get(cur, "payee").to_string());
        row.insert("memo".into(), get(cur, "memo").to_string());
        row.insert("amount".into(), normalize_amount_string(get(cur, "amount")));
        row.insert("category".into(), get(cur, "category").to_string());
        row.insert("number".into(), get(cur, "number").to_string());
        rows.push(row);
        cur.clear();
    };
    for line in data.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('!') {
            continue;
        }
        if line == "^" {
            flush(&mut cur, &mut rows);
            continue;
        }
        let mut chars = line.chars();
        let Some(code) = chars.next() else {
            continue;
        };
        let val = chars.as_str().trim().to_string();
        match code {
            'D' | 'd' => {
                cur.insert("date".into(), val);
            }
            'T' | 't' | 'U' | 'u' => {
                if get(&cur, "amount").is_empty() || matches!(code, 'T' | 't') {
                    cur.insert("amount".into(), val);
                }
            }
            'P' | 'p' => {
                cur.insert("payee".into(), val);
            }
            'M' | 'm' => {
                cur.insert("memo".into(), val);
            }
            'L' | 'l' => {
                cur.insert("category".into(), val);
            }
            'N' | 'n' => {
                cur.insert("number".into(), val);
            }
            _ => {}
        }
    }
    flush(&mut cur, &mut rows);
    Ok((
        rows,
        cols(&["date", "payee", "memo", "amount", "category", "number"]),
    ))
}

#[allow(clippy::expect_used)]
static PDF_YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(20\d{2}|19\d{2})\b").expect("pdf year regex"));
/// Lines starting with YYYY-MM-DD, MM/DD/YYYY, MM/DD/YY, or Mon DD and ending
/// with a currency amount.
#[allow(clippy::expect_used)]
static PDF_TXN_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*((?:\d{4}-\d{2}-\d{2})|(?:\d{1,2}/\d{1,2}(?:/\d{2,4})?)|(?:(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\s+\d{1,2}(?:,?\s+\d{4})?))\s+(.+?)\s+([+-]?\(?\$?\s*[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)\.\d{2}\)?-?)\s*$",
    )
    .expect("pdf txn line regex")
});

/// Extracts text streams from a PDF (uncompressed and FlateDecode content
/// streams, plus a plain-text fallback) and parses bank statement
/// transaction lines.
pub fn parse_pdf_statement(data: &[u8]) -> Result<(Vec<Row>, Vec<String>), AppError> {
    if data.trim_ascii().is_empty() {
        return Err(AppError::invalid("content", "PDF statement data is empty"));
    }
    let text = if data.trim_ascii().starts_with(b"%PDF-") {
        let extracted = extract_pdf_text(data);
        if extracted.trim().is_empty() {
            String::from_utf8_lossy(data).into_owned()
        } else {
            extracted
        }
    } else {
        String::from_utf8_lossy(data).into_owned()
    };

    let mut default_year = Utc::now().year();
    if let Some(m) = PDF_YEAR_RE.captures(&text)
        && let Ok(y) = m[1].parse::<i32>()
        && (1970..=2100).contains(&y)
    {
        default_year = y;
    }

    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(m) = PDF_TXN_LINE_RE.captures(line) else {
            continue;
        };
        let date = normalize_flex_date(&m[1], default_year);
        let desc = m[2].trim().to_string();
        let amt = normalize_amount_string(&m[3]);
        if date.is_empty() || desc.is_empty() || amt.is_empty() {
            continue;
        }
        let mut row = Row::new();
        row.insert("date".into(), date);
        row.insert("description".into(), desc);
        row.insert("amount".into(), amt);
        rows.push(row);
    }
    Ok((rows, cols(&["date", "description", "amount"])))
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn extract_pdf_text(data: &[u8]) -> String {
    let mut out = String::new();
    let mut pos = 0;
    while let Some(idx) = find_bytes(&data[pos..], b"stream") {
        let mut start = pos + idx + "stream".len();
        // Skip CR/LF after "stream".
        if data.get(start) == Some(&b'\r') {
            start += 1;
        }
        if data.get(start) == Some(&b'\n') {
            start += 1;
        }
        let Some(end_idx) = find_bytes(&data[start..], b"endstream") else {
            break;
        };
        let raw = data[start..start + end_idx].trim_ascii_end_crlf();
        pos = start + end_idx + "endstream".len();

        let mut decoded = raw.to_vec();
        let mut buf = Vec::new();
        if ZlibDecoder::new(raw)
            .take(8 << 20)
            .read_to_end(&mut buf)
            .is_ok()
            && !buf.is_empty()
        {
            decoded = buf;
        }
        let extracted = parse_pdf_content_operators(&decoded);
        if !extracted.is_empty() {
            out.push_str(&extracted);
            out.push('\n');
        }
    }
    out
}

trait TrimCrlf {
    fn trim_ascii_end_crlf(&self) -> &[u8];
}

impl TrimCrlf for [u8] {
    /// Go `bytes.TrimRight(b, "\r\n")`.
    fn trim_ascii_end_crlf(&self) -> &[u8] {
        let mut end = self.len();
        while end > 0 && matches!(self[end - 1], b'\r' | b'\n') {
            end -= 1;
        }
        &self[..end]
    }
}

fn parse_pdf_content_operators(stream: &[u8]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let flush = |cur: &mut Vec<u8>, lines: &mut Vec<String>| {
        let s = String::from_utf8_lossy(cur).trim().to_string();
        if !s.is_empty() {
            lines.push(s);
        }
        cur.clear();
    };
    let n = stream.len();
    let mut i = 0;
    while i < n {
        let c = stream[i];
        if c == b'(' {
            let (s, next) = read_pdf_literal_string(stream, i);
            if !cur.is_empty() && !cur.ends_with(b" ") && !s.starts_with(b" ") {
                cur.push(b' ');
            }
            cur.extend_from_slice(&s);
            i = next;
            continue;
        }
        if c == b'[' {
            // Array of strings/kerning numbers for the TJ operator.
            i += 1;
            while i < n && stream[i] != b']' {
                if stream[i] == b'(' {
                    let (s, next) = read_pdf_literal_string(stream, i);
                    cur.extend_from_slice(&s);
                    i = next;
                } else {
                    i += 1;
                }
            }
            if i < n && stream[i] == b']' {
                i += 1;
            }
            continue;
        }
        // Line-break operators: Td, TD, T*, ET.
        if (c == b'T' && i + 1 < n && matches!(stream[i + 1], b'd' | b'D' | b'*'))
            || (c == b'E' && i + 1 < n && stream[i + 1] == b'T')
        {
            flush(&mut cur, &mut lines);
            i += 2;
            continue;
        }
        i += 1;
    }
    flush(&mut cur, &mut lines);
    lines.join("\n")
}

fn read_pdf_literal_string(b: &[u8], start: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut i = start;
    while i < b.len() {
        let ch = b[i];
        if ch == b'\\' && i + 1 < b.len() {
            i += 1;
            match b[i] {
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                other => out.push(other),
            }
            i += 1;
            continue;
        }
        if ch == b'(' {
            if depth > 0 {
                out.push(ch);
            }
            depth += 1;
            i += 1;
            continue;
        }
        if ch == b')' {
            depth -= 1;
            i += 1;
            if depth <= 0 {
                break;
            }
            out.push(ch);
            continue;
        }
        out.push(ch);
        i += 1;
    }
    (out, i)
}

/// Navigates a dot-separated path into a JSON payload and extracts an array
/// of objects into flattened rows and deterministic column headers.
pub fn extract_json_path_rows(
    body: &[u8],
    json_path: &str,
) -> Result<(Vec<Row>, Vec<String>), AppError> {
    if body.trim_ascii().is_empty() {
        return Err(AppError::invalid("body", "JSON response body is empty"));
    }
    // Like Go's `Decoder.Decode`, only the first value is read.
    let root: Value = serde_json::Deserializer::from_slice(body)
        .into_iter::<Value>()
        .next()
        .ok_or_else(|| AppError::invalid("body", "JSON response body is empty"))?
        .map_err(|e| AppError::invalid("body", format!("invalid JSON: {e}")))?;

    let mut cur = &root;
    let clean = json_path.trim();
    let clean = clean.strip_prefix('$').unwrap_or(clean);
    let clean = clean.strip_prefix('.').unwrap_or(clean);
    if !clean.is_empty() {
        for seg in clean.split('.') {
            let seg = seg.trim();
            if seg.is_empty() {
                continue;
            }
            cur = match cur {
                Value::Object(m) => m.get(seg).ok_or_else(|| {
                    AppError::invalid("json_path", format!("path segment {seg:?} not found"))
                })?,
                Value::Array(a) => seg
                    .parse::<i64>()
                    .ok()
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| a.get(i))
                    .ok_or_else(|| {
                        AppError::invalid("json_path", format!("invalid array index {seg:?}"))
                    })?,
                _ => {
                    return Err(AppError::invalid(
                        "json_path",
                        format!("cannot traverse segment {seg:?} on scalar value"),
                    ));
                }
            };
        }
    }

    let items: Vec<&Value> = match cur {
        Value::Array(a) => a.iter().collect(),
        Value::Object(_) => vec![cur],
        _ => {
            return Err(AppError::invalid(
                "json_path",
                "target value is not a JSON array or object",
            ));
        }
    };

    let mut col_seen = HashSet::new();
    let mut out_cols = Vec::new();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let mut flat = Row::new();
        match item {
            Value::Object(obj) => flatten_json_object("", obj, &mut flat),
            other => {
                flat.insert("value".into(), format_json_scalar(other));
            }
        }
        if flat.is_empty() {
            continue;
        }
        // BTreeMap keys are already sorted.
        for k in flat.keys() {
            if col_seen.insert(k.clone()) {
                out_cols.push(k.clone());
            }
        }
        rows.push(flat);
    }
    Ok((rows, out_cols))
}

fn flatten_json_object(prefix: &str, obj: &serde_json::Map<String, Value>, dst: &mut Row) {
    for (k, v) in obj {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            Value::Object(o) => flatten_json_object(&key, o, dst),
            Value::Array(a) => {
                let parts: Vec<String> = a.iter().map(format_json_scalar).collect();
                dst.insert(key, parts.join(", "));
            }
            other => {
                dst.insert(key, format_json_scalar(other));
            }
        }
    }
}

fn format_json_scalar(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "TRUE".into(),
        Value::Bool(false) => "FALSE".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            (_, _, Some(f)) => format_float(f),
            _ => n.to_string(),
        },
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn parse_csv_rows(data: &str) -> Result<(Vec<Row>, Vec<String>), AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(data.as_bytes());
    let mut records = Vec::new();
    for rec in reader.records() {
        let rec = rec.map_err(|e| AppError::invalid("content", format!("invalid CSV: {e}")))?;
        records.push(rec);
    }
    let Some(first) = records.first() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let columns: Vec<String> = first
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let h = h.trim();
            if h.is_empty() {
                format!("col_{}", i + 1)
            } else {
                h.to_string()
            }
        })
        .collect();
    let mut rows = Vec::new();
    for rec in &records[1..] {
        let mut row = Row::new();
        let mut non_empty = false;
        for (i, col) in columns.iter().enumerate() {
            if let Some(v) = rec.get(i) {
                let v = v.trim();
                row.insert(col.clone(), v.to_string());
                if !v.is_empty() {
                    non_empty = true;
                }
            }
        }
        if non_empty {
            rows.push(row);
        }
    }
    Ok((rows, columns))
}

// --- Deterministic Deduplication & Auto-Categorization ---

fn get_ci(row: &Row, key: &str) -> String {
    if let Some(v) = row.get(key) {
        return v.trim().to_string();
    }
    let lk = key.to_lowercase();
    row.iter()
        .find(|(k, _)| k.to_lowercase() == lk)
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default()
}

/// A deterministic SHA-256 hash for a row using `dedup_cols`, defaulting to
/// fitid if present, then date+description/name/payee+amount, else the full row.
pub fn row_dedup_hash(row: &Row, columns: &[String], dedup_cols: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let fitid = get_ci(row, "fitid");
    let (d, a) = (get_ci(row, "date"), get_ci(row, "amount"));
    if !dedup_cols.is_empty() {
        for c in dedup_cols {
            parts.push(format!(
                "{}={}",
                c.trim().to_lowercase(),
                get_ci(row, c).to_lowercase()
            ));
        }
    } else if !fitid.is_empty() {
        parts.push(format!("fitid={}", fitid.to_lowercase()));
    } else if !d.is_empty() && !a.is_empty() {
        let mut desc = get_ci(row, "description");
        if desc.is_empty() {
            desc = get_ci(row, "name");
        }
        if desc.is_empty() {
            desc = get_ci(row, "payee");
        }
        parts.push(format!("date={}", d.to_lowercase()));
        parts.push(format!("desc={}", desc.to_lowercase()));
        parts.push(format!(
            "amount={}",
            normalize_amount_string(&a).to_lowercase()
        ));
    } else {
        let mut keys: Vec<String> = if columns.is_empty() {
            row.keys().cloned().collect()
        } else {
            columns.to_vec()
        };
        keys.sort();
        for k in keys {
            parts.push(format!(
                "{}={}",
                k.to_lowercase(),
                get_ci(row, &k).to_lowercase()
            ));
        }
    }
    hex::encode(Sha256::digest(parts.join("\x1f").as_bytes()))
}

fn field_values<'a>(row: &'a Row, name: &str) -> impl Iterator<Item = &'a str> {
    let name = name.to_lowercase();
    row.iter()
        .filter(move |(k, v)| k.to_lowercase() == name && !v.trim().is_empty())
        .map(|(_, v)| v.trim())
}

pub(super) fn match_category_rule(row: &Row, rule: &CategoryRule) -> bool {
    let pat = rule.pattern.trim();
    if pat.is_empty() || rule.category.trim().is_empty() {
        return false;
    }
    let mut candidates: Vec<&str> = Vec::new();
    let field = rule.field.trim();
    if !field.is_empty() {
        candidates.extend(field_values(row, field));
    } else {
        for f in ["description", "name", "payee", "memo"] {
            candidates.extend(field_values(row, f));
        }
        if candidates.is_empty() {
            candidates.extend(row.values().map(|v| v.trim()).filter(|v| !v.is_empty()));
        }
    }
    let mode = match rule.match_mode.trim().to_lowercase().as_str() {
        "" => "contains".to_string(),
        m => m.to_string(),
    };
    // The regex is compiled once; an invalid pattern never matches.
    let re = (mode == "regex")
        .then(|| Regex::new(&format!("(?i){pat}")).ok())
        .flatten();
    candidates.into_iter().any(|text| match mode.as_str() {
        "exact" => text.to_lowercase() == pat.to_lowercase(),
        "regex" => re.as_ref().is_some_and(|re| re.is_match(text)),
        _ => text.to_lowercase().contains(&pat.to_lowercase()),
    })
}

fn row_description_for_categorizer(row: &Row) -> String {
    for f in ["description", "name", "payee", "memo", "merchant", "title"] {
        if let Some(v) = field_values(row, f).next() {
            return v.to_string();
        }
    }
    String::new()
}

fn lookup_ci(row: &Row, key: &str) -> String {
    if let Some(v) = row.get(key) {
        return v.clone();
    }
    let lk = key.to_lowercase();
    row.iter()
        .find(|(k, _)| k.to_lowercase() == lk)
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

fn collect_known_categories(rules: &[CategoryRule], existing: &[Row]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |c: &str| {
        let c = c.trim();
        if c.is_empty() {
            return;
        }
        if seen.insert(c.to_lowercase()) {
            out.push(c.to_string());
        }
    };
    for r in rules {
        add(&r.category);
    }
    for row in existing {
        add(&lookup_ci(row, "category"));
    }
    for def in [
        "Food & Dining",
        "Groceries",
        "Transport",
        "Housing",
        "Utilities",
        "Software",
        "Shopping",
        "Healthcare",
        "Income",
        "Transfer",
        "Other",
    ] {
        add(def);
    }
    out
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// A month token: a 3-letter abbreviation or a full name, any case (Go's
/// `Jan` / `January` layout verbs).
fn month_from_name(tok: &str) -> Option<u32> {
    let t = tok.to_lowercase();
    MONTHS
        .iter()
        .position(|m| *m == t || (t.len() == 3 && m.starts_with(&t)))
        .map(|i| i as u32 + 1)
}

#[allow(clippy::expect_used)]
static DATE_ISO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$").expect("iso date regex"));
#[allow(clippy::expect_used)]
static DATE_SLASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2})/(\d{1,2})/(\d{4}|\d{2})$").expect("slash date regex"));
#[allow(clippy::expect_used)]
static DATE_NAMED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z]+)\s+(\d{1,2})(?:,?\s+(\d{4}))?$").expect("named date regex")
});
#[allow(clippy::expect_used)]
static DATE_NO_YEAR_SLASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2})/(\d{1,2})$").expect("no-year date regex"));

fn ymd(y: i32, m: u32, d: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(y, m, d)
}

/// Go resolves a two-digit year to 19xx from 69 and 20xx below.
fn two_digit_year(yy: i32) -> i32 {
    if yy >= 69 { 1900 + yy } else { 2000 + yy }
}

/// Normalizes the date shapes banks and QIF files use to `YYYY-MM-DD`; any
/// other text comes back unchanged. `default_year` fills a missing year.
pub(super) fn normalize_flex_date(raw: &str, default_year: i32) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    // QIF apostrophe year format: "01/15'26" or "1/5'2026".
    let s = s.replace('\'', "/");
    let s = s.as_str();
    let fmt = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    let num = |m: &regex::Captures<'_>, i: usize| m[i].parse::<i32>().unwrap_or(0);

    if let Some(m) = DATE_ISO_RE.captures(s)
        && let Some(d) = ymd(num(&m, 1), num(&m, 2) as u32, num(&m, 3) as u32)
    {
        return fmt(d);
    }
    if let Some(m) = DATE_SLASH_RE.captures(s) {
        let y = if m[3].len() == 4 {
            num(&m, 3)
        } else {
            two_digit_year(num(&m, 3))
        };
        if let Some(d) = ymd(y, num(&m, 1) as u32, num(&m, 2) as u32) {
            return fmt(d);
        }
    }
    let year_or_default = |y: i32| if y == 0 { Utc::now().year() } else { y };
    if let Some(m) = DATE_NAMED_RE.captures(s)
        && let Some(month) = month_from_name(&m[1])
    {
        let day = num(&m, 2) as u32;
        if let Some(y) = m.get(3) {
            if let Some(d) = y
                .as_str()
                .parse::<i32>()
                .ok()
                .and_then(|y| ymd(y, month, day))
            {
                return fmt(d);
            }
        } else if let Some(d) = roll_date(year_or_default(default_year), month, day) {
            return fmt(d);
        }
    }
    if let Some(m) = DATE_NO_YEAR_SLASH_RE.captures(s)
        && let Some(d) = roll_date(
            year_or_default(default_year),
            num(&m, 1) as u32,
            num(&m, 2) as u32,
        )
    {
        return fmt(d);
    }
    s.to_string()
}

/// `time.Date(year, month, day)`: a day past the month's end rolls into the
/// next month. The day was already valid in year 0 (a leap year), so only
/// 29 February can roll.
fn roll_date(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Day-of-month limits mirror Go parsing a layout without a year (year 0).
    let max_day = match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > max_day {
        return None;
    }
    ymd(year, month, 1)?.checked_add_signed(Duration::days(i64::from(day) - 1))
}

/// An existing sheet's header row and data rows, and its last used row.
fn extract_sheet_table(sh: &Sheet) -> (Vec<String>, Vec<Row>, i64) {
    if sh.cells.is_empty() {
        return (Vec::new(), Vec::new(), 0);
    }
    let (mut max_col, mut max_row) = (0, 0);
    for r in sh.cells.keys() {
        if let Some((c, row)) = parse_cell_ref(r) {
            max_col = max_col.max(c);
            max_row = max_row.max(row);
        }
    }
    if max_col == 0 || max_row == 0 {
        return (Vec::new(), Vec::new(), 0);
    }
    let raw = |c: i64, r: i64| {
        sh.cells
            .get(&format_cell_ref(c, r))
            .map(|cell| cell.raw.trim().to_string())
            .unwrap_or_default()
    };
    let headers: Vec<String> = (1..=max_col)
        .map(|c| {
            let h = raw(c, 1);
            if h.is_empty() { index_to_col(c) } else { h }
        })
        .collect();
    let mut rows = Vec::new();
    for r in 2..=max_row {
        let mut row = Row::new();
        for c in 1..=max_col {
            let v = raw(c, r);
            if !v.is_empty() {
                row.insert(headers[(c - 1) as usize].clone(), v);
            }
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    (headers, rows, max_row)
}

// --- Service Methods ---

impl Service {
    /// Parses CSV/OFX/QIF/PDF bank statements, deduplicates against existing
    /// rows in the target sheet, applies deterministic rules and optional
    /// local-only categorization, and appends new rows to the workbook.
    pub async fn import_smart_file(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: ImportSmartFileInput,
    ) -> Result<SmartImportResult, AppError> {
        let kind = input.kind.trim().to_lowercase();
        let raw_bytes = if input.content_base64.trim().is_empty() {
            input.content.clone().into_bytes()
        } else {
            STANDARD
                .decode(input.content_base64.trim())
                .map_err(|e| AppError::invalid("content_base64", format!("invalid base64: {e}")))?
        };
        let (rows, columns) = match kind.as_str() {
            "csv" => parse_csv_rows(&String::from_utf8_lossy(&raw_bytes))?,
            "ofx" => parse_ofx(&String::from_utf8_lossy(&raw_bytes))?,
            "qif" => parse_qif(&String::from_utf8_lossy(&raw_bytes))?,
            "pdf_statement" => parse_pdf_statement(&raw_bytes)?,
            _ => {
                return Err(AppError::invalid(
                    "kind",
                    "must be csv, ofx, qif, or pdf_statement",
                ));
            }
        };
        let sheet_name = match input.sheet_name.trim() {
            "" => "Transactions",
            n => n,
        };
        self.ingest_rows_into_sheet(
            ws,
            user,
            workbook_id,
            sheet_name,
            rows,
            &columns,
            &input.dedup_columns,
            &input.category_rules,
            input.auto_categorize_local,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn ingest_rows_into_sheet(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        sheet_name: &str,
        incoming: Vec<Row>,
        incoming_cols: &[String],
        dedup_cols: &[String],
        rules: &[CategoryRule],
        auto_categorize_local: bool,
    ) -> Result<SmartImportResult, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut wb = load_workbook(&mut tx, ws, user, workbook_id, true).await?;

        let mut next_sheets = wb.sheets.clone();
        let lower = sheet_name.to_lowercase();
        let sheet_idx = next_sheets
            .iter()
            .position(|s| s.name.to_lowercase() == lower);

        let (existing_headers, existing_rows, max_existing_row) = match sheet_idx {
            Some(i) => extract_sheet_table(&next_sheets[i]),
            None => (Vec::new(), Vec::new(), 0),
        };

        // Header order: existing headers first, then new incoming columns,
        // plus "category" if categorizing.
        let mut headers: Vec<String> = Vec::new();
        let mut header_seen = HashSet::new();
        let mut add_header = |h: &str| {
            let h = h.trim();
            if !h.is_empty() && header_seen.insert(h.to_lowercase()) {
                headers.push(h.to_string());
            }
        };
        for h in existing_headers.iter().chain(incoming_cols) {
            add_header(h);
        }
        if !rules.is_empty() || auto_categorize_local {
            add_header("category");
        }

        let mut seen_hashes: HashSet<String> = existing_rows
            .iter()
            .map(|r| row_dedup_hash(r, &headers, dedup_cols))
            .collect();

        // Filter duplicates, against the sheet and within the batch.
        let mut unique_rows: Vec<Row> = Vec::with_capacity(incoming.len());
        let mut skipped_dup = 0;
        for row in &incoming {
            if !seen_hashes.insert(row_dedup_hash(row, &headers, dedup_cols)) {
                skipped_dup += 1;
                continue;
            }
            unique_rows.push(row.clone());
        }

        // Deterministic category rules first.
        let mut cat_rule_count = 0;
        let mut uncategorized: Vec<usize> = Vec::new();
        for (i, row) in unique_rows.iter_mut().enumerate() {
            if !get(row, "category").trim().is_empty() {
                continue;
            }
            match rules.iter().find(|rule| match_category_rule(row, rule)) {
                Some(rule) => {
                    row.insert("category".into(), rule.category.trim().to_string());
                    cat_rule_count += 1;
                }
                None => uncategorized.push(i),
            }
        }

        // Local-only auto-categorization for what's left (never cloud).
        let mut cat_local_count = 0;
        if auto_categorize_local
            && !uncategorized.is_empty()
            && let Some(categorizer) = &self.local_categorizer
        {
            let mut desc_set = BTreeSet::new();
            let mut descriptions = Vec::new();
            for &idx in &uncategorized {
                let d = row_description_for_categorizer(&unique_rows[idx]);
                if !d.is_empty() && desc_set.insert(d.clone()) {
                    descriptions.push(d);
                }
            }
            if !descriptions.is_empty() {
                let categories = collect_known_categories(rules, &existing_rows);
                if let Ok(classified) = categorizer.categorize(&descriptions, &categories).await
                    && !classified.is_empty()
                {
                    for &idx in &uncategorized {
                        let d = row_description_for_categorizer(&unique_rows[idx]);
                        let cat = classified.get(&d).map_or("", |c| c.trim());
                        if !cat.is_empty() {
                            unique_rows[idx].insert("category".into(), cat.to_string());
                            cat_local_count += 1;
                        }
                    }
                }
            }
        }

        // Write headers and appended rows into the target sheet.
        let idx = match sheet_idx {
            Some(i) => i,
            None => {
                next_sheets.push(Sheet {
                    id: new_sheet_id(sheet_name),
                    name: sheet_name.to_string(),
                    frozen_rows: 1,
                    ..Default::default()
                });
                next_sheets.len() - 1
            }
        };
        let target = &mut next_sheets[idx];
        let header_fmt = CellFormat {
            bold: true,
            ..Default::default()
        };
        for (c_idx, h) in headers.iter().enumerate() {
            target
                .cells
                .entry(format_cell_ref(c_idx as i64 + 1, 1))
                .or_insert_with(|| Cell {
                    raw: h.clone(),
                    format: Some(header_fmt.clone()),
                });
        }
        let start_row = (max_existing_row + 1).max(2);
        for (r_offset, row) in unique_rows.iter().enumerate() {
            let r = start_row + r_offset as i64;
            for (c_idx, h) in headers.iter().enumerate() {
                let val = lookup_ci(row, h);
                if val.is_empty() {
                    continue;
                }
                target.cells.insert(
                    format_cell_ref(c_idx as i64 + 1, r),
                    Cell {
                        raw: val,
                        format: None,
                    },
                );
            }
        }
        let result_sheet_name = target.name.clone();

        if !unique_rows.is_empty() || existing_headers.is_empty() {
            let (version, updated_at) =
                write_sheets(&mut tx, ws, user, workbook_id, &next_sheets).await?;
            wb.version = version;
            wb.updated_at = updated_at;
            wb.sheets = next_sheets;
        }
        tx.commit().await.map_err(db)?;

        let proposals = self
            .list_proposals_for_workbook(ws, user, &wb, "pending")
            .await?;
        Ok(SmartImportResult {
            workbook: WorkbookDetail {
                evaluated: evaluate_workbook(&wb.sheets),
                workbook: wb,
                proposals,
            },
            sheet_name: result_sheet_name,
            rows_parsed: incoming.len(),
            rows_imported: unique_rows.len(),
            rows_skipped_dup: skipped_dup,
            rows_categorized_rule: cat_rule_count,
            rows_categorized_local: cat_local_count,
        })
    }

    /// Lists all saved data feeds for a workbook.
    pub async fn list_feeds(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
    ) -> Result<Vec<DataFeed>, AppError> {
        self.load_workbook_pool(ws, user, workbook_id).await?;
        let rows = sqlx::query_as::<_, SheetDataFeed>(sqlx::AssertSqlSafe(format!(
            "SELECT {FEED_COLUMNS}
FROM sheet_data_feeds
WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
ORDER BY updated_at DESC"
        )))
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        Ok(rows.into_iter().map(feed_from_row).collect())
    }

    /// Creates a new saved data feed on a workbook.
    pub async fn create_feed(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        input: CreateFeedInput,
    ) -> Result<DataFeed, AppError> {
        self.load_workbook_pool(ws, user, workbook_id).await?;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid("name", "must not be empty"));
        }
        let sheet_name = match input.sheet_name.trim() {
            "" => name,
            s => s,
        };
        let kind = input.kind.trim().to_lowercase();
        if !matches!(
            kind.as_str(),
            "csv" | "ofx" | "qif" | "pdf_statement" | "http_request"
        ) {
            return Err(AppError::invalid(
                "kind",
                "must be csv, ofx, qif, pdf_statement, or http_request",
            ));
        }
        if input.schedule_minutes < 0 {
            return Err(AppError::invalid("schedule_minutes", "must be >= 0"));
        }
        let dedup = clean_column_list(&input.dedup_columns);
        let row = sqlx::query_as::<_, SheetDataFeed>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO sheet_data_feeds (
workspace_id, user_id, workbook_id, sheet_name, name, kind,
http_request_id, json_path, dedup_columns_json, category_rules_json,
auto_categorize_local, schedule_minutes
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
RETURNING {FEED_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(workbook_id)
        .bind(sheet_name)
        .bind(name)
        .bind(kind)
        .bind(input.http_request_id)
        .bind(input.json_path.trim())
        .bind(serde_json::to_value(&dedup).map_err(json_err)?)
        .bind(serde_json::to_value(&input.category_rules).map_err(json_err)?)
        .bind(input.auto_categorize_local)
        .bind(input.schedule_minutes)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(feed_from_row(row))
    }

    /// Updates a saved data feed's configuration.
    pub async fn update_feed(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        feed_id: Uuid,
        input: UpdateFeedInput,
    ) -> Result<DataFeed, AppError> {
        let mut f = load_feed(&self.pool, ws, user, workbook_id, feed_id).await?;
        if let Some(n) = &input.name {
            let n = n.trim();
            if n.is_empty() {
                return Err(AppError::invalid("name", "must not be empty"));
            }
            f.name = n.to_string();
        }
        if let Some(sn) = &input.sheet_name {
            let sn = sn.trim();
            if sn.is_empty() {
                return Err(AppError::invalid("sheet_name", "must not be empty"));
            }
            f.sheet_name = sn.to_string();
        }
        if input.clear_http_request {
            f.http_request_id = None;
        } else if input.http_request_id.is_some() {
            f.http_request_id = input.http_request_id;
        }
        if let Some(p) = &input.json_path {
            f.json_path = p.trim().to_string();
        }
        if let Some(d) = &input.dedup_columns {
            f.dedup_columns = clean_column_list(d);
        }
        if let Some(r) = input.category_rules {
            f.category_rules = r;
        }
        if let Some(a) = input.auto_categorize_local {
            f.auto_categorize_local = a;
        }
        if let Some(m) = input.schedule_minutes {
            if m < 0 {
                return Err(AppError::invalid("schedule_minutes", "must be >= 0"));
            }
            f.schedule_minutes = m;
        }
        let row = sqlx::query_as::<_, SheetDataFeed>(sqlx::AssertSqlSafe(format!(
            "UPDATE sheet_data_feeds
SET sheet_name = $1, name = $2, http_request_id = $3, json_path = $4,
dedup_columns_json = $5, category_rules_json = $6,
auto_categorize_local = $7, schedule_minutes = $8, updated_at = now()
WHERE id = $9 AND workbook_id = $10 AND workspace_id = $11 AND user_id = $12
RETURNING {FEED_COLUMNS}"
        )))
        .bind(&f.sheet_name)
        .bind(&f.name)
        .bind(f.http_request_id)
        .bind(&f.json_path)
        .bind(serde_json::to_value(&f.dedup_columns).map_err(json_err)?)
        .bind(serde_json::to_value(&f.category_rules).map_err(json_err)?)
        .bind(f.auto_categorize_local)
        .bind(f.schedule_minutes)
        .bind(feed_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .ok_or(AppError::NotFound)?;
        Ok(feed_from_row(row))
    }

    /// Deletes a saved data feed.
    pub async fn delete_feed(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        feed_id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM sheet_data_feeds
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4",
        )
        .bind(feed_id)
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

    /// Executes the feed's saved HTTP Client request, extracts rows at
    /// `json_path`, deduplicates and categorizes them, appends them to the
    /// target sheet, and updates feed status.
    pub async fn run_http_feed(
        &self,
        ws: Uuid,
        user: Uuid,
        workbook_id: Uuid,
        feed_id: Uuid,
    ) -> Result<RunFeedResult, AppError> {
        let Some(runner) = &self.http_client else {
            return Err(AppError::conflict("HTTP Client service is not configured"));
        };
        let feed = load_feed(&self.pool, ws, user, workbook_id, feed_id).await?;
        if feed.kind != "http_request" {
            return Err(AppError::invalid(
                "kind",
                "only http_request feeds can be executed remotely",
            ));
        }
        let request_id = match feed.http_request_id {
            Some(id) if !id.is_nil() => id,
            _ => {
                return Err(AppError::invalid(
                    "http_request_id",
                    "feed has no linked HTTP request",
                ));
            }
        };

        let outcome = async {
            let exec = runner.run_saved_request(ws, user, request_id).await?;
            if !exec.error.is_empty() {
                return Err(AppError::conflict(format!(
                    "HTTP request failed: {}",
                    exec.error
                )));
            }
            if exec.status_code >= 400 {
                return Err(AppError::conflict(format!(
                    "HTTP request returned status {}",
                    exec.status_code
                )));
            }
            let (rows, columns) =
                extract_json_path_rows(exec.response_body.as_bytes(), &feed.json_path)?;
            self.ingest_rows_into_sheet(
                ws,
                user,
                workbook_id,
                &feed.sheet_name,
                rows,
                &columns,
                &feed.dedup_columns,
                &feed.category_rules,
                feed.auto_categorize_local,
            )
            .await
        }
        .await;

        let imp = match outcome {
            Ok(imp) => imp,
            Err(run_err) => {
                // Recording the failure is best effort, as in Go.
                let _ = sqlx::query(
                    "UPDATE sheet_data_feeds
SET last_run_at = now(), last_status = 'error', last_error = $1, updated_at = now()
WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5",
                )
                .bind(run_err.to_string())
                .bind(feed_id)
                .bind(workbook_id)
                .bind(ws)
                .bind(user)
                .execute(&self.pool)
                .await;
                return Err(run_err);
            }
        };

        let imported = i32::try_from(imp.rows_imported).unwrap_or(i32::MAX);
        let row = sqlx::query_as::<_, SheetDataFeed>(sqlx::AssertSqlSafe(format!(
            "UPDATE sheet_data_feeds
SET last_run_at = now(), last_status = 'ok', last_error = '',
rows_imported = rows_imported + $1, updated_at = now()
WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5
RETURNING {FEED_COLUMNS}"
        )))
        .bind(imported)
        .bind(feed_id)
        .bind(workbook_id)
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(RunFeedResult {
            feed: feed_from_row(row),
            import: imp,
        })
    }
}

// --- Internal Feed Helpers ---

const FEED_COLUMNS: &str = "id, workspace_id, user_id, workbook_id, sheet_name, name, kind, http_request_id, json_path, dedup_columns_json, category_rules_json, auto_categorize_local, schedule_minutes, last_run_at, last_status, last_error, rows_imported, created_at, updated_at";

fn feed_from_row(row: SheetDataFeed) -> DataFeed {
    // Go ignores malformed JSON columns and falls back to empty lists.
    DataFeed {
        id: row.id,
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        workbook_id: row.workbook_id,
        sheet_name: row.sheet_name,
        name: row.name,
        kind: row.kind,
        http_request_id: row.http_request_id,
        json_path: row.json_path,
        dedup_columns: serde_json::from_value(row.dedup_columns_json).unwrap_or_default(),
        category_rules: serde_json::from_value(row.category_rules_json).unwrap_or_default(),
        auto_categorize_local: row.auto_categorize_local,
        schedule_minutes: row.schedule_minutes,
        last_run_at: row.last_run_at,
        last_status: row.last_status,
        last_error: row.last_error,
        rows_imported: row.rows_imported,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

async fn load_feed(
    pool: &PgPool,
    ws: Uuid,
    user: Uuid,
    workbook_id: Uuid,
    feed_id: Uuid,
) -> Result<DataFeed, AppError> {
    sqlx::query_as::<_, SheetDataFeed>(sqlx::AssertSqlSafe(format!(
        "SELECT {FEED_COLUMNS}
FROM sheet_data_feeds
WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4"
    )))
    .bind(feed_id)
    .bind(workbook_id)
    .bind(ws)
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .map(feed_from_row)
    .ok_or(AppError::NotFound)
}
