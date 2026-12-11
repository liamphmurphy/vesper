//! Port of `server/internal/wiki/bases.go`: Knowledge Bases, saved views over
//! pages (table, board, gallery) with filters, sorting, computed columns,
//! covers and grouping.
//!
//! Go's dynamic `any` values are [`serde_json::Value`]; the one non-JSON
//! value Go carries (`updated_at` as a `time.Time`) is the [`Cell::Time`]
//! variant. `EvaluateBase` takes one connection where Go took a pool and a
//! `*store.Queries`.

use std::cmp::Ordering;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::KnowledgeBase as KnowledgeBaseRow;

use super::notes::Save;
use super::pages::{PageQuery, PageRow, open_page, page_kind, query_pages};
use super::queries::db;
use super::service::Service;
use crate::artifacts::{Properties, decode_properties};

pub const BASE_VIEW_TABLE: &str = "table";
pub const BASE_VIEW_BOARD: &str = "board";
pub const BASE_VIEW_GALLERY: &str = "gallery";

const DEFAULT_BASE_LIMIT: i64 = 100;
const MAX_BASE_LIMIT: i64 = 500;
const MAX_BULK_BASE_CELLS: usize = 50;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}
fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseFilter {
    pub field: String,
    pub op: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseSort {
    pub field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseColumn {
    pub key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty", rename = "type")]
    pub r#type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub formula: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub width: i32,
    #[serde(skip_serializing_if = "is_false")]
    pub hidden: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseSpec {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tag: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audience: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "is_false")]
    pub include_agent: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub view: String,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub filters: Vec<BaseFilter>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub sort: Vec<BaseSort>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub columns: Vec<BaseColumn>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group_by: String,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub board_columns: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_property: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub limit: i64,
}

/// JSON `null` decodes as an empty value, as Go's `json.Unmarshal` leaves a
/// slice nil.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KnowledgeBase {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub folder: String,
    pub view_type: String,
    pub spec: BaseSpec,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BaseInput {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub view_type: String,
    pub spec: BaseSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaseRow {
    pub id: Uuid,
    pub title: String,
    pub path: String,
    pub folder: String,
    pub audience: String,
    pub summary: String,
    pub kind: String,
    pub properties: Properties,
    pub computed: Map<String, Value>,
    pub tags: Vec<String>,
    pub word_count: i32,
    pub pending: i32,
    pub unresolved: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_url: String,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaseBoardGroup {
    pub key: String,
    pub label: String,
    pub count: usize,
    pub rows: Vec<BaseRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaseQueryResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_id: Option<Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub view_type: String,
    pub spec: BaseSpec,
    pub columns: Vec<BaseColumn>,
    pub discovered_properties: Vec<String>,
    pub rows: Vec<BaseRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<BaseBoardGroup>,
    pub total: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BasePropertyUpdate {
    pub page_id: Uuid,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub set: Map<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
}

// ------------------------------------------------------------ parsing

/// Parses a Knowledge Base specification from either JSON or an
/// Obsidian-style YAML subset. It never executes arbitrary code or expressions.
pub fn parse_base_spec(raw: &str) -> Result<BaseSpec, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(BaseSpec::default());
    }
    let parsed: Value = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed)
            .map_err(|e| AppError::invalid("spec", format!("invalid JSON base spec: {e}")))?
    } else {
        serde_yaml::from_str(trimmed)
            .map_err(|e| AppError::invalid("spec", format!("invalid YAML base spec: {e}")))?
    };
    let doc = match parsed {
        Value::Null => return Ok(BaseSpec::default()),
        Value::Object(m) => m,
        _ => {
            return Err(AppError::invalid(
                "spec",
                "invalid YAML base spec: expected a mapping",
            ));
        }
    };
    let get = |k: &str| doc.get(k).unwrap_or(&Value::Null);

    let mut spec = BaseSpec {
        folder: as_string(get("folder")).trim_matches('/').to_owned(),
        tag: {
            let t = as_string(get("tag"));
            let t = t.trim();
            t.strip_prefix('#').unwrap_or(t).to_owned()
        },
        audience: as_string(get("audience")).trim().to_owned(),
        text: as_string(get("text")).trim().to_owned(),
        kind: as_string(get("kind")).trim().to_owned(),
        include_agent: as_bool(get("include_agent")),
        view: as_string(get("view")).trim().to_owned(),
        ..BaseSpec::default()
    };
    if spec.view.is_empty() {
        spec.view = as_string(get("view_type")).trim().to_owned();
    }
    spec.group_by = as_string(get("group_by")).trim().to_owned();
    spec.cover_property = as_string(get("cover_property")).trim().to_owned();
    if let Some(v) = doc.get("limit") {
        let n = as_int(v).ok_or_else(|| AppError::invalid("limit", "must be an integer"))?;
        spec.limit = n;
    }
    if let Some(v) = doc.get("board_columns").filter(|v| !v.is_null()) {
        spec.board_columns =
            parse_string_list(v).map_err(|e| AppError::invalid("board_columns", e))?;
    }
    if let Some(v) = doc.get("columns").filter(|v| !v.is_null()) {
        spec.columns = parse_base_columns(v).map_err(|e| AppError::invalid("columns", e))?;
    }
    if let Some(v) = doc.get("filters").filter(|v| !v.is_null()) {
        spec.filters = parse_base_filters(v).map_err(|e| AppError::invalid("filters", e))?;
    }
    if let Some(v) = doc.get("sort").filter(|v| !v.is_null()) {
        spec.sort = parse_base_sorts(v).map_err(|e| AppError::invalid("sort", e))?;
    }
    validate_base_spec(&mut spec)?;
    Ok(spec)
}

fn validate_base_spec(spec: &mut BaseSpec) -> Result<(), AppError> {
    if !spec.view.is_empty() {
        spec.view = normalize_base_view_type(&spec.view)?.to_owned();
    }
    for f in &mut spec.filters {
        f.field = f.field.trim().to_owned();
        let op = normalize_filter_op(&f.op);
        if op.is_empty() {
            return Err(AppError::invalid(
                "filters",
                format!("unsupported filter operator {:?}", f.op),
            ));
        }
        f.op = op.to_owned();
        if f.field.is_empty() && op != "has_tag" {
            return Err(AppError::invalid("filters", "filter field is required"));
        }
    }
    for s in &mut spec.sort {
        s.field = s.field.trim().to_owned();
        if s.field.is_empty() {
            return Err(AppError::invalid("sort", "sort field is required"));
        }
        match s.dir.trim().to_lowercase().as_str() {
            "" | "asc" => s.dir = "asc".to_owned(),
            "desc" => s.dir = "desc".to_owned(),
            _ => return Err(AppError::invalid("sort", "sort dir must be asc or desc")),
        }
    }
    Ok(())
}

fn normalize_base_view_type(raw: &str) -> Result<&'static str, AppError> {
    match raw.trim().to_lowercase().as_str() {
        "" | BASE_VIEW_TABLE => Ok(BASE_VIEW_TABLE),
        BASE_VIEW_BOARD => Ok(BASE_VIEW_BOARD),
        BASE_VIEW_GALLERY => Ok(BASE_VIEW_GALLERY),
        _ => Err(AppError::invalid(
            "view_type",
            "must be table, board, or gallery",
        )),
    }
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_string_list(v: &Value) -> Result<Vec<String>, String> {
    match v {
        Value::Array(items) => Ok(items
            .iter()
            .map(|i| as_string(i).trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()),
        Value::String(s) => Ok(split_list(s)),
        _ => Err("expected a list of strings".to_owned()),
    }
}

fn parse_base_columns(v: &Value) -> Result<Vec<BaseColumn>, String> {
    let Value::Array(items) = v else {
        return Err("expected a list of column names or objects".to_owned());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(x) => {
                let key = x.trim();
                if key.is_empty() {
                    continue;
                }
                let mut col = BaseColumn {
                    key: key.to_owned(),
                    label: humanize_column_key(key),
                    ..BaseColumn::default()
                };
                if is_known_formula(key) {
                    col.r#type = "computed".to_owned();
                    col.formula = key.to_owned();
                }
                out.push(col);
            }
            Value::Object(x) => {
                let s = |k: &str| {
                    as_string(x.get(k).unwrap_or(&Value::Null))
                        .trim()
                        .to_owned()
                };
                let mut key = s("key");
                if key.is_empty() {
                    key = s("field");
                }
                if key.is_empty() {
                    return Err("column object missing key".to_owned());
                }
                let mut col = BaseColumn {
                    key,
                    label: s("label"),
                    r#type: s("type"),
                    formula: s("formula"),
                    hidden: as_bool(x.get("hidden").unwrap_or(&Value::Null)),
                    ..BaseColumn::default()
                };
                if let Some(w) = x.get("width").and_then(as_int)
                    && w > 0
                {
                    col.width = i32::try_from(w).unwrap_or(i32::MAX);
                }
                if col.label.is_empty() {
                    col.label = humanize_column_key(&col.key);
                }
                if !col.formula.is_empty() && col.r#type.is_empty() {
                    col.r#type = "computed".to_owned();
                }
                out.push(col);
            }
            _ => return Err("column entry must be a string or object".to_owned()),
        }
    }
    Ok(out)
}

#[allow(clippy::expect_used)]
static SHORTHAND_FILTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z0-9_.-]+)\s+(==|!=|>=|<=|>|<|eq|neq|contains|not_contains|gt|gte|lt|lte|has_tag|is_empty|not_empty)(?:\s+(.*))?$")
        .expect("static regex")
});

fn parse_base_filters(v: &Value) -> Result<Vec<BaseFilter>, String> {
    let Value::Array(items) = v else {
        return Err("expected a list of filters".to_owned());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Object(x) => {
                let s = |k: &str| {
                    as_string(x.get(k).unwrap_or(&Value::Null))
                        .trim()
                        .to_owned()
                };
                out.push(BaseFilter {
                    field: s("field"),
                    op: s("op"),
                    value: x.get("value").filter(|v| !v.is_null()).cloned(),
                });
            }
            Value::String(x) => {
                let s = x.trim();
                if s.is_empty() {
                    continue;
                }
                let m = SHORTHAND_FILTER_RE
                    .captures(s)
                    .ok_or_else(|| format!("cannot parse filter {s:?}"))?;
                let val = m
                    .get(3)
                    .map_or("", |g| g.as_str())
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'');
                out.push(BaseFilter {
                    field: m[1].to_owned(),
                    op: m[2].to_owned(),
                    value: (!val.is_empty()).then(|| Value::String(val.to_owned())),
                });
            }
            _ => return Err("filter entry must be an object or expression string".to_owned()),
        }
    }
    Ok(out)
}

fn parse_base_sorts(v: &Value) -> Result<Vec<BaseSort>, String> {
    let Value::Array(items) = v else {
        return Err("expected a list of sort entries".to_owned());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Object(x) => {
                let s = |k: &str| {
                    as_string(x.get(k).unwrap_or(&Value::Null))
                        .trim()
                        .to_owned()
                };
                out.push(BaseSort {
                    field: s("field"),
                    dir: s("dir"),
                });
            }
            Value::String(x) => {
                let mut s = x.trim().to_owned();
                if s.is_empty() {
                    continue;
                }
                let mut dir = "asc".to_owned();
                if let Some(rest) = s.strip_prefix('-') {
                    dir = "desc".to_owned();
                    s = rest.trim().to_owned();
                } else {
                    let parts: Vec<&str> = s.split_whitespace().collect();
                    if parts.len() == 2 {
                        dir = parts[1].to_lowercase();
                        s = parts[0].to_owned();
                    }
                }
                out.push(BaseSort { field: s, dir });
            }
            _ => return Err("sort entry must be a string or object".to_owned()),
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ values

/// A value a row field can hold: JSON, or a timestamp (`updated_at`).
#[derive(Debug, Clone)]
enum Cell {
    J(Value),
    Time(DateTime<Utc>),
}

impl Cell {
    const NIL: Cell = Cell::J(Value::Null);

    fn string(&self) -> String {
        match self {
            Cell::J(v) => as_string(v),
            Cell::Time(t) => t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }
    }

    fn float(&self) -> Option<f64> {
        match self {
            Cell::J(v) => as_float(v),
            Cell::Time(_) => None,
        }
    }

    fn time(&self) -> Option<DateTime<Utc>> {
        match self {
            Cell::J(Value::String(s)) => parse_time(s),
            Cell::J(_) => None,
            Cell::Time(t) => Some(*t),
        }
    }

    fn string_slice(&self) -> Option<Vec<String>> {
        match self {
            Cell::J(Value::Array(items)) => Some(items.iter().map(as_string).collect()),
            _ => None,
        }
    }
}

fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.len() < 10 {
        return None;
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    if let Ok(t) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(t.and_utc());
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc())
}

fn humanize_column_key(key: &str) -> String {
    let key = key.trim();
    if key.is_empty() {
        return String::new();
    }
    match key.to_lowercase().as_str() {
        "word_count" => return "Words".to_owned(),
        "reading_minutes" => return "Read Time".to_owned(),
        "updated_at" => return "Updated".to_owned(),
        "updated_age_days" => return "Age (Days)".to_owned(),
        "property_count" => return "Properties".to_owned(),
        _ => {}
    }
    key.split(['_', '-', ' '])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut cs = p.chars();
            match cs.next() {
                Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn as_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                n.as_f64().map(|f| f.to_string()).unwrap_or_default()
            }
        }
        Value::Array(items) => items
            .iter()
            .map(|i| as_string(i).trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => v.to_string(),
    }
}

fn as_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else {
                n.as_f64()
                    .filter(|f| f.trunc() == *f && f.abs() < 9.0e18)
                    .map(|f| f as i64)
            }
        }
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn as_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() { None } else { s.parse().ok() }
        }
        _ => None,
    }
}

fn is_empty_cell(c: &Cell) -> bool {
    match c {
        Cell::J(Value::Null) => true,
        Cell::J(Value::String(s)) => s.trim().is_empty(),
        Cell::J(Value::Array(a)) => a.is_empty(),
        Cell::J(Value::Object(m)) => m.is_empty(),
        _ => false,
    }
}

fn values_equal(actual: &Cell, target: &Cell) -> bool {
    let (ea, et) = (is_empty_cell(actual), is_empty_cell(target));
    if ea && et {
        return true;
    }
    if ea || et {
        return false;
    }
    if let Some(slice) = actual.string_slice() {
        let want = target.string().trim().to_lowercase();
        return slice.iter().any(|i| i.trim().to_lowercase() == want);
    }
    if let (Some(a), Some(b)) = (actual.float(), target.float()) {
        return a == b;
    }
    if let Cell::J(Value::Bool(a)) = actual {
        if let Cell::J(Value::Bool(b)) = target {
            return a == b;
        }
        return a.to_string() == target.string().trim().to_lowercase();
    }
    actual.string().trim().to_lowercase() == target.string().trim().to_lowercase()
}

fn value_contains(actual: &Cell, target: &Cell) -> bool {
    let needle = target.string().trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    if let Some(slice) = actual.string_slice() {
        return slice.iter().any(|i| i.to_lowercase().contains(&needle));
    }
    actual.string().to_lowercase().contains(&needle)
}

fn compare_values(a: &Cell, b: &Cell) -> Ordering {
    if let (Some(fa), Some(fb)) = (a.float(), b.float()) {
        if fa < fb {
            return Ordering::Less;
        }
        if fa > fb {
            return Ordering::Greater;
        }
        return Ordering::Equal;
    }
    if let (Some(ta), Some(tb)) = (a.time(), b.time()) {
        return ta.cmp(&tb);
    }
    let sa = a.string().trim().to_lowercase();
    let sb = b.string().trim().to_lowercase();
    sa.cmp(&sb)
}

// ------------------------------------------------------------ rows

fn path_folder(p: &str) -> String {
    let p = p.trim_matches('/');
    match p.rfind('/') {
        Some(idx) if idx > 0 => p[..idx].to_owned(),
        _ => String::new(),
    }
}

fn extract_tags(props: &Properties) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        let s = s.trim();
        let s = s.strip_prefix('#').unwrap_or(s);
        if !s.is_empty() && !out.iter().any(|o| o == s) {
            out.push(s.to_owned());
        }
    };
    match props.get("tags") {
        Some(Value::Array(items)) => {
            for i in items {
                add(&as_string(i));
            }
        }
        Some(Value::String(s)) => {
            for part in s.split(',') {
                add(part);
            }
        }
        _ => {}
    }
    out
}

fn reading_minutes(word_count: i32) -> i32 {
    if word_count <= 0 {
        return 0;
    }
    (word_count + 219) / 220
}

#[allow(clippy::expect_used)]
static TARGET_PCT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^target_pct\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)$").expect("static regex")
});

fn is_known_formula(name: &str) -> bool {
    let f = name.trim().to_lowercase();
    matches!(
        f.as_str(),
        "word_count"
            | "reading_minutes"
            | "property_count"
            | "pending"
            | "unresolved"
            | "updated_age_days"
    ) || TARGET_PCT_RE.is_match(&f)
}

fn eval_base_formula(formula: &str, row: &BaseRow, now: DateTime<Utc>) -> Option<Value> {
    let f = formula.trim().to_lowercase();
    match f.as_str() {
        "word_count" => return Some(json!(row.word_count)),
        "reading_minutes" => return Some(json!(reading_minutes(row.word_count))),
        "property_count" => return Some(json!(row.properties.len())),
        "pending" => return Some(json!(row.pending)),
        "unresolved" => return Some(json!(row.unresolved)),
        "updated_age_days" => {
            let secs = (now - row.updated_at).num_seconds() as f64;
            let days = (secs / 3600.0 / 24.0).floor().max(0.0) as i64;
            return Some(json!(days));
        }
        _ => {}
    }
    let m = TARGET_PCT_RE.captures(&f)?;
    let target: f64 = match m[1].parse() {
        Ok(t) if t > 0.0 => t,
        _ => return Some(json!(0)),
    };
    let pct = (f64::from(row.word_count) / target * 100.0).round();
    Some(json!(pct.clamp(0.0, 100.0) as i64))
}

fn build_base_row(p: &PageRow, spec: &BaseSpec, now: DateTime<Utc>) -> BaseRow {
    let props = p.properties.clone();
    let mut row = BaseRow {
        id: p.id,
        title: p.title.clone(),
        path: p.path.clone(),
        folder: path_folder(&p.path),
        audience: p.audience.clone(),
        summary: p.summary.clone(),
        kind: p.kind.clone(),
        tags: extract_tags(&props),
        properties: props,
        computed: Map::new(),
        word_count: p.word_count,
        pending: p.pending,
        unresolved: p.unresolved,
        cover_url: String::new(),
        updated_at: p.updated,
        version_id: p.version,
    };
    row.computed
        .insert("word_count".to_owned(), json!(p.word_count));
    row.computed.insert(
        "reading_minutes".to_owned(),
        json!(reading_minutes(p.word_count)),
    );
    for col in &spec.columns {
        let mut formula = col.formula.trim().to_owned();
        if formula.is_empty() && (col.r#type == "computed" || is_known_formula(&col.key)) {
            formula.clone_from(&col.key);
        }
        if !formula.is_empty()
            && let Some(val) = eval_base_formula(&formula, &row, now)
        {
            row.computed.insert(col.key.clone(), val);
        }
    }
    row
}

fn normalize_filter_op(op: &str) -> &'static str {
    match op.trim().to_lowercase().as_str() {
        "eq" | "=" | "==" => "eq",
        "neq" | "!=" => "neq",
        "contains" => "contains",
        "not_contains" => "not_contains",
        "gt" | ">" => "gt",
        "gte" | ">=" => "gte",
        "lt" | "<" => "lt",
        "lte" | "<=" => "lte",
        "is_empty" => "is_empty",
        "not_empty" => "not_empty",
        "has_tag" => "has_tag",
        _ => "",
    }
}

fn row_field_value(row: &BaseRow, field: &str) -> Cell {
    let key = field.trim();
    let s = |v: &str| Cell::J(Value::String(v.to_owned()));
    match key.to_lowercase().as_str() {
        "title" => return s(&row.title),
        "path" => return s(&row.path),
        "folder" => return s(&row.folder),
        "audience" => return s(&row.audience),
        "summary" => return s(&row.summary),
        "kind" => return s(&row.kind),
        "word_count" => return Cell::J(json!(row.word_count)),
        "pending" => return Cell::J(json!(row.pending)),
        "unresolved" => return Cell::J(json!(row.unresolved)),
        "updated_at" => return Cell::Time(row.updated_at),
        "tags" => return Cell::J(json!(row.tags)),
        _ => {}
    }
    if let Some(v) = row.computed.get(key) {
        return Cell::J(v.clone());
    }
    if let Some(v) = row.properties.get(key) {
        return Cell::J(v.clone());
    }
    let lk = key.to_lowercase();
    for (k, v) in &row.properties {
        if k.to_lowercase() == lk {
            return Cell::J(v.clone());
        }
    }
    Cell::NIL
}

fn filter_target(f: &BaseFilter) -> Cell {
    Cell::J(f.value.clone().unwrap_or(Value::Null))
}

fn matches_base_filter(row: &BaseRow, f: &BaseFilter) -> bool {
    let op = normalize_filter_op(&f.op);
    let target = filter_target(f);
    if op == "has_tag" {
        let want = target.string();
        let want = want.trim();
        let want = want.strip_prefix('#').unwrap_or(want).to_lowercase();
        if want.is_empty() {
            return false;
        }
        let tags = if !f.field.is_empty() && !f.field.eq_ignore_ascii_case("tags") {
            row_field_value(row, &f.field)
                .string_slice()
                .unwrap_or_default()
        } else {
            row.tags.clone()
        };
        return tags
            .iter()
            .any(|t| t.strip_prefix('#').unwrap_or(t).to_lowercase() == want);
    }
    let val = row_field_value(row, &f.field);
    match op {
        "is_empty" => is_empty_cell(&val),
        "not_empty" => !is_empty_cell(&val),
        "eq" => values_equal(&val, &target),
        "neq" => !values_equal(&val, &target),
        "contains" => value_contains(&val, &target),
        "not_contains" => !value_contains(&val, &target),
        "gt" | "gte" | "lt" | "lte" => {
            if is_empty_cell(&val) || is_empty_cell(&target) {
                return false;
            }
            let cmp = compare_values(&val, &target);
            match op {
                "gt" => cmp == Ordering::Greater,
                "gte" => cmp != Ordering::Less,
                "lt" => cmp == Ordering::Less,
                _ => cmp != Ordering::Greater,
            }
        }
        _ => false,
    }
}

fn sort_base_rows(rows: &mut [BaseRow], sorts: &[BaseSort]) {
    if rows.len() <= 1 {
        return;
    }
    rows.sort_by(|a, b| {
        for s in sorts {
            let va = row_field_value(a, &s.field);
            let vb = row_field_value(b, &s.field);
            let (ea, eb) = (is_empty_cell(&va), is_empty_cell(&vb));
            if ea && eb {
                continue;
            }
            // Keep empty values at the end regardless of sort direction.
            if ea {
                return Ordering::Greater;
            }
            if eb {
                return Ordering::Less;
            }
            let cmp = compare_values(&va, &vb);
            if cmp != Ordering::Equal {
                return if s.dir.eq_ignore_ascii_case("desc") {
                    cmp.reverse()
                } else {
                    cmp
                };
            }
        }
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.id.to_string().cmp(&b.id.to_string()))
    });
}

// ------------------------------------------------------------ covers

#[allow(clippy::expect_used)]
static ATTACHMENT_UUID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"attachment:([0-9a-fA-F-]{36})").expect("static regex"));

fn resolve_cover_property_value(val: &Cell) -> String {
    let s = val.string();
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with("/api/v1/") || s.starts_with("https://") || s.starts_with("http://") {
        return s.to_owned();
    }
    if let Some(m) = ATTACHMENT_UUID_RE.captures(s)
        && let Ok(id) = Uuid::parse_str(&m[1])
    {
        return format!("/api/v1/knowledge/assets/{id}");
    }
    if let Ok(id) = Uuid::parse_str(s) {
        return format!("/api/v1/knowledge/assets/{id}");
    }
    String::new()
}

async fn populate_base_covers(
    conn: &mut PgConnection,
    ws: Uuid,
    rows: &mut [BaseRow],
    cover_prop: &str,
) -> Result<(), AppError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut need_asset: Vec<Uuid> = Vec::new();
    let mut version_idx: std::collections::HashMap<Uuid, Vec<usize>> = Default::default();
    #[allow(clippy::needless_range_loop)]
    for i in 0..rows.len() {
        if !cover_prop.is_empty() {
            let u = resolve_cover_property_value(&row_field_value(&rows[i], cover_prop));
            if !u.is_empty() {
                rows[i].cover_url = u;
                continue;
            }
        }
        for key in ["cover", "image"] {
            let v = rows[i].properties.get(key).cloned().unwrap_or(Value::Null);
            let u = resolve_cover_property_value(&Cell::J(v));
            if !u.is_empty() {
                rows[i].cover_url = u;
                break;
            }
        }
        if rows[i].cover_url.is_empty()
            && let Some(vid) = rows[i].version_id
        {
            if !version_idx.contains_key(&vid) {
                need_asset.push(vid);
            }
            version_idx.entry(vid).or_default().push(i);
        }
    }
    if need_asset.is_empty() {
        return Ok(());
    }
    let found: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT ON (r.version_id) r.version_id, a.id
FROM page_asset_refs r
JOIN knowledge_assets a ON a.id = r.asset_id
WHERE r.version_id = ANY($1::uuid[])
  AND a.workspace_id = $2
  AND a.content_type LIKE 'image/%'
ORDER BY r.version_id, a.created_at ASC, a.id ASC",
    )
    .bind(&need_asset)
    .bind(ws)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    for (vid, asset_id) in found {
        let url = format!("/api/v1/knowledge/assets/{asset_id}");
        for &idx in version_idx.get(&vid).map_or(&[][..], |v| v.as_slice()) {
            if rows[idx].cover_url.is_empty() {
                rows[idx].cover_url.clone_from(&url);
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------ columns and groups

fn discover_base_properties(rows: &[BaseRow]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for r in rows {
        for k in r.properties.keys() {
            if !k.is_empty() {
                seen.insert(k.clone());
            }
        }
    }
    seen.into_iter().collect()
}

fn resolve_base_columns(
    spec_cols: &[BaseColumn],
    discovered: &[String],
    rows: &[BaseRow],
) -> Vec<BaseColumn> {
    if !spec_cols.is_empty() {
        let mut out = spec_cols.to_vec();
        for c in &mut out {
            if c.label.is_empty() {
                c.label = humanize_column_key(&c.key);
            }
            if c.r#type.is_empty() {
                c.r#type = infer_column_type(&c.key, rows);
            }
        }
        return out;
    }
    let mut cols = vec![BaseColumn {
        key: "title".into(),
        label: "Title".into(),
        r#type: "text".into(),
        ..BaseColumn::default()
    }];
    let mut added = 0;
    for k in discovered {
        if added >= 8 {
            break;
        }
        if k.eq_ignore_ascii_case("zettel_id") || k.eq_ignore_ascii_case("aliases") {
            continue;
        }
        cols.push(BaseColumn {
            key: k.clone(),
            label: humanize_column_key(k),
            r#type: infer_column_type(k, rows),
            ..BaseColumn::default()
        });
        added += 1;
    }
    cols.push(BaseColumn {
        key: "word_count".into(),
        label: "Words".into(),
        r#type: "computed".into(),
        formula: "word_count".into(),
        ..BaseColumn::default()
    });
    cols.push(BaseColumn {
        key: "updated_at".into(),
        label: "Updated".into(),
        r#type: "date".into(),
        ..BaseColumn::default()
    });
    cols
}

fn infer_column_type(key: &str, rows: &[BaseRow]) -> String {
    match key.to_lowercase().as_str() {
        "tags" => return "tags".into(),
        "updated_at" => return "date".into(),
        "word_count" | "reading_minutes" | "property_count" | "pending" | "unresolved"
        | "updated_age_days" => return "computed".into(),
        _ => {}
    }
    if is_known_formula(key) {
        return "computed".into();
    }
    for r in rows {
        let Some(v) = r.properties.get(key) else {
            continue;
        };
        if is_empty_cell(&Cell::J(v.clone())) {
            continue;
        }
        match v {
            Value::Bool(_) => return "checkbox".into(),
            Value::Number(_) => return "number".into(),
            Value::Array(_) => return "tags".into(),
            Value::String(s) => {
                if parse_time(s).is_some() && s.trim().len() >= 10 {
                    return "date".into();
                }
                return "text".into();
            }
            _ => {}
        }
    }
    "text".into()
}

fn infer_board_group_by(discovered: &[String]) -> String {
    if let Some(k) = discovered.iter().find(|k| k.eq_ignore_ascii_case("status")) {
        return k.clone();
    }
    const SKIP: [&str; 7] = [
        "tags",
        "aliases",
        "cover",
        "image",
        "zettel_id",
        "source",
        "source_title",
    ];
    discovered
        .iter()
        .find(|k| !SKIP.contains(&k.to_lowercase().as_str()))
        .cloned()
        .unwrap_or_else(|| "audience".to_owned())
}

fn group_base_rows(rows: &[BaseRow], group_by: &str, board_cols: &[String]) -> Vec<BaseBoardGroup> {
    use std::collections::{BTreeMap, HashMap, HashSet};
    let mut buckets: BTreeMap<String, Vec<BaseRow>> = BTreeMap::new();
    let mut canonical: HashMap<String, String> = HashMap::new();
    for r in rows {
        let raw = row_field_value(r, group_by).string().trim().to_owned();
        let norm = raw.to_lowercase();
        if !raw.is_empty() {
            canonical.entry(norm.clone()).or_insert(raw);
        }
        buckets.entry(norm).or_default().push(r.clone());
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut groups = Vec::new();
    // 1. Honor explicit board_columns ordering first (including empty lanes).
    for col in board_cols {
        let label = col.trim();
        if label.is_empty() {
            continue;
        }
        let norm = label.to_lowercase();
        if !used.insert(norm.clone()) {
            continue;
        }
        let lane = buckets.get(&norm).cloned().unwrap_or_default();
        groups.push(BaseBoardGroup {
            key: label.to_owned(),
            label: label.to_owned(),
            count: lane.len(),
            rows: lane,
        });
    }
    // 2. Extra non-empty values, sorted alphabetically (BTreeMap order).
    for (norm, lane) in &buckets {
        if norm.is_empty() || used.contains(norm) {
            continue;
        }
        let label = canonical.get(norm).cloned().unwrap_or_default();
        groups.push(BaseBoardGroup {
            key: label.clone(),
            label,
            count: lane.len(),
            rows: lane.clone(),
        });
    }
    // 3. Unassigned lane for rows with empty group values.
    if let Some(un) = buckets.get("").filter(|l| !l.is_empty()) {
        groups.push(BaseBoardGroup {
            key: String::new(),
            label: "Unassigned".to_owned(),
            count: un.len(),
            rows: un.clone(),
        });
    }
    groups
}

// ------------------------------------------------------------ evaluation

/// Queries Knowledge pages visible to the caller (the task-local
/// [`pageview`] viewer), applies deterministic computed columns, filters,
/// sorting, cover resolution, column discovery, and optional board grouping.
pub async fn evaluate_base(
    conn: &mut PgConnection,
    ws: Uuid,
    mut spec: BaseSpec,
) -> Result<BaseQueryResult, AppError> {
    validate_base_spec(&mut spec)?;
    let view_type = normalize_base_view_type(&spec.view)?;
    spec.view = view_type.to_owned();

    let mut limit = spec.limit;
    if limit <= 0 {
        limit = DEFAULT_BASE_LIMIT;
    }
    limit = limit.min(MAX_BASE_LIMIT);
    spec.limit = limit;

    // query_pages caps each SQL call at 200 rows; loop offsets up to fetch_cap.
    let mut fetch_cap = limit + 1;
    if !spec.filters.is_empty() || !spec.sort.is_empty() {
        fetch_cap = MAX_BASE_LIMIT + 1;
    }
    let mut fetched: Vec<PageRow> = Vec::new();
    let mut source_has_more = false;
    let mut offset = 0_i64;
    while (fetched.len() as i64) < fetch_cap {
        let batch = 200.min(fetch_cap - fetched.len() as i64);
        let tbl = query_pages(
            conn,
            ws,
            PageQuery {
                text: spec.text.clone(),
                folder: spec.folder.clone(),
                tag: spec.tag.clone(),
                audience: spec.audience.clone(),
                kind: spec.kind.clone(),
                include_agent: spec.include_agent,
                limit: batch,
                offset,
                ..PageQuery::default()
            },
        )
        .await?;
        let n = tbl.rows.len();
        fetched.extend(tbl.rows);
        if !tbl.has_more || n == 0 {
            break;
        }
        offset += n as i64;
        if fetched.len() as i64 >= fetch_cap {
            source_has_more = true;
            break;
        }
    }

    let now = Utc::now();
    let mut rows: Vec<BaseRow> = fetched
        .iter()
        .map(|p| build_base_row(p, &spec, now))
        .filter(|r| spec.filters.iter().all(|f| matches_base_filter(r, f)))
        .collect();
    sort_base_rows(&mut rows, &spec.sort);

    let total = rows.len();
    let mut has_more = source_has_more;
    if total as i64 > limit {
        rows.truncate(limit as usize);
        has_more = true;
    }
    populate_base_covers(conn, ws, &mut rows, &spec.cover_property).await?;

    let discovered = discover_base_properties(&rows);
    let columns = resolve_base_columns(&spec.columns, &discovered, &rows);
    let mut group_by = spec.group_by.trim().to_owned();
    if group_by.is_empty() && view_type == BASE_VIEW_BOARD {
        group_by = infer_board_group_by(&discovered);
    }
    let groups = if group_by.is_empty() {
        Vec::new()
    } else {
        group_base_rows(&rows, &group_by, &spec.board_columns)
    };
    Ok(BaseQueryResult {
        base_id: None,
        name: String::new(),
        view_type: view_type.to_owned(),
        spec,
        columns,
        discovered_properties: discovered,
        rows,
        groups,
        total,
        has_more,
    })
}

// ------------------------------------------------------------ CRUD

const BASE_COLUMNS: &str = "id, workspace_id, created_by, name, description, folder, view_type, spec, created_at, updated_at";

fn to_knowledge_base(r: KnowledgeBaseRow) -> Result<KnowledgeBase, AppError> {
    let mut spec: BaseSpec = if r.spec.is_null() || r.spec == json!("") {
        BaseSpec::default()
    } else {
        serde_json::from_value(r.spec).map_err(|e| AppError::Internal(e.into()))?
    };
    if spec.view.is_empty() {
        spec.view.clone_from(&r.view_type);
    }
    if spec.folder.is_empty() && !r.folder.is_empty() {
        spec.folder.clone_from(&r.folder);
    }
    Ok(KnowledgeBase {
        id: r.id,
        name: r.name,
        description: r.description,
        folder: r.folder,
        view_type: r.view_type,
        spec,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

pub async fn list_bases(pool: &PgPool, ws: Uuid) -> Result<Vec<KnowledgeBase>, AppError> {
    sqlx::query_as::<_, KnowledgeBaseRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {BASE_COLUMNS} FROM knowledge_bases WHERE workspace_id = $1 ORDER BY updated_at DESC, id DESC"
    )))
    .bind(ws)
    .fetch_all(pool)
    .await
    .map_err(db)?
    .into_iter()
    .map(to_knowledge_base)
    .collect()
}

pub async fn get_base(pool: &PgPool, ws: Uuid, id: Uuid) -> Result<KnowledgeBase, AppError> {
    let r = sqlx::query_as::<_, KnowledgeBaseRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {BASE_COLUMNS} FROM knowledge_bases WHERE id = $1 AND workspace_id = $2"
    )))
    .bind(id)
    .bind(ws)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(AppError::NotFound)?;
    to_knowledge_base(r)
}

pub async fn get_base_by_name(
    pool: &PgPool,
    ws: Uuid,
    name: &str,
) -> Result<KnowledgeBase, AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::invalid("name", "is required"));
    }
    let r = sqlx::query_as::<_, KnowledgeBaseRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {BASE_COLUMNS} FROM knowledge_bases WHERE workspace_id = $1 AND lower(name) = lower($2) ORDER BY updated_at DESC LIMIT 1"
    )))
    .bind(ws)
    .bind(name)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(AppError::NotFound)?;
    to_knowledge_base(r)
}

pub async fn create_base(
    pool: &PgPool,
    ws: Uuid,
    created_by: Option<Uuid>,
    input: BaseInput,
) -> Result<KnowledgeBase, AppError> {
    let (name, view_type, folder, spec) = normalize_base_input(&input)?;
    let r = sqlx::query_as::<_, KnowledgeBaseRow>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO knowledge_bases (workspace_id, created_by, name, description, folder, view_type, spec)
VALUES ($1, $2, $3, $4, $5, $6, $7)
RETURNING {BASE_COLUMNS}"
    )))
    .bind(ws)
    .bind(created_by)
    .bind(name)
    .bind(input.description.trim())
    .bind(folder)
    .bind(view_type)
    .bind(spec)
    .fetch_one(pool)
    .await
    .map_err(db)?;
    to_knowledge_base(r)
}

pub async fn update_base(
    pool: &PgPool,
    ws: Uuid,
    id: Uuid,
    input: BaseInput,
) -> Result<KnowledgeBase, AppError> {
    let (name, view_type, folder, spec) = normalize_base_input(&input)?;
    let r = sqlx::query_as::<_, KnowledgeBaseRow>(sqlx::AssertSqlSafe(format!(
        "UPDATE knowledge_bases
SET name = $3,
    description = $4,
    folder = $5,
    view_type = $6,
    spec = $7,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2
RETURNING {BASE_COLUMNS}"
    )))
    .bind(id)
    .bind(ws)
    .bind(name)
    .bind(input.description.trim())
    .bind(folder)
    .bind(view_type)
    .bind(spec)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(AppError::NotFound)?;
    to_knowledge_base(r)
}

pub async fn delete_base(pool: &PgPool, ws: Uuid, id: Uuid) -> Result<(), AppError> {
    let res = sqlx::query("DELETE FROM knowledge_bases WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(ws)
        .execute(pool)
        .await
        .map_err(db)?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

impl Service {
    pub async fn list_bases(&self, ws: Uuid) -> Result<Vec<KnowledgeBase>, AppError> {
        list_bases(&self.pool, ws).await
    }

    pub async fn get_base(&self, ws: Uuid, id: Uuid) -> Result<KnowledgeBase, AppError> {
        get_base(&self.pool, ws, id).await
    }

    pub async fn get_base_by_name(&self, ws: Uuid, name: &str) -> Result<KnowledgeBase, AppError> {
        get_base_by_name(&self.pool, ws, name).await
    }

    pub async fn create_base(
        &self,
        ws: Uuid,
        created_by: Option<Uuid>,
        input: BaseInput,
    ) -> Result<KnowledgeBase, AppError> {
        create_base(&self.pool, ws, created_by, input).await
    }

    pub async fn update_base(
        &self,
        ws: Uuid,
        id: Uuid,
        input: BaseInput,
    ) -> Result<KnowledgeBase, AppError> {
        update_base(&self.pool, ws, id, input).await
    }

    pub async fn delete_base(&self, ws: Uuid, id: Uuid) -> Result<(), AppError> {
        delete_base(&self.pool, ws, id).await
    }
}

/// Returns name, view type, folder and the spec as JSON.
fn normalize_base_input(
    input: &BaseInput,
) -> Result<(String, &'static str, String, Value), AppError> {
    let name = input.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::invalid("name", "must be 1–200 characters"));
    }
    let mut vt = input.view_type.trim();
    if vt.is_empty() {
        vt = &input.spec.view;
    }
    let view_type = normalize_base_view_type(vt)?;
    let mut spec = input.spec.clone();
    validate_base_spec(&mut spec)?;
    let mut folder = input.folder.trim().trim_matches('/').to_owned();
    if folder.is_empty() {
        folder = spec.folder.trim().trim_matches('/').to_owned();
    }
    if spec.folder.is_empty() && !folder.is_empty() {
        spec.folder.clone_from(&folder);
    }
    if spec.view.is_empty() {
        spec.view = view_type.to_owned();
    }
    let raw = serde_json::to_value(&spec).map_err(|e| AppError::Internal(e.into()))?;
    Ok((name, view_type, folder, raw))
}

/// Updates frontmatter properties on up to 50 pages as the signed-in person,
/// versioning each page cleanly via `update_as_user`.
pub async fn bulk_update_base_properties_as_user(
    svc: &Service,
    ws: Uuid,
    user: Uuid,
    updates: &[BasePropertyUpdate],
) -> Result<Vec<BaseRow>, AppError> {
    if updates.is_empty() || updates.len() > MAX_BULK_BASE_CELLS {
        return Err(AppError::invalid(
            "updates",
            format!("provide 1 to {MAX_BULK_BASE_CELLS} updates"),
        ));
    }
    pageview::person(user, async {
        let now = Utc::now();
        let mut out = Vec::with_capacity(updates.len());
        for upd in updates {
            if upd.page_id.is_nil() {
                return Err(AppError::invalid("page_id", "is required"));
            }
            let v = {
                let mut conn = svc.pool.acquire().await.map_err(db)?;
                open_page(&mut conn, ws, &upd.page_id.to_string()).await?.1
            };
            let mut props = decode_properties(&v.properties);
            for k in &upd.unset {
                props.remove(k.trim());
            }
            for (k, val) in &upd.set {
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                if val.is_null() {
                    props.remove(k);
                } else {
                    props.insert(k.to_owned(), val.clone());
                }
            }
            let res = svc
                .update_as_user(
                    ws,
                    user,
                    upd.page_id,
                    Save {
                        properties: Some(props),
                        note: "Updated properties from Base".to_owned(),
                        ..Save::default()
                    },
                    None,
                    None,
                )
                .await?;

            // Re-read the latest version metadata for the returned BaseRow.
            let mut conn = svc.pool.acquire().await.map_err(db)?;
            let (a, latest) = open_page(&mut conn, ws, &res.note.id.to_string()).await?;
            let mut kind = "document".to_owned();
            if a.sheet_workbook_id.is_some() {
                kind = "sheet".to_owned();
            } else if let Some(cid) = a.canvas_id
                && let Ok(Some(ck)) =
                    sqlx::query_scalar::<_, String>("SELECT kind FROM chat_canvases WHERE id = $1")
                        .bind(cid)
                        .fetch_optional(&mut *conn)
                        .await
            {
                kind = page_kind(&ck).to_owned();
            }
            let pr = PageRow {
                id: a.id,
                title: a.title.clone(),
                path: a.path.clone().unwrap_or_default(),
                audience: a.audience.clone(),
                summary: a.summary.clone(),
                properties: decode_properties(&latest.properties),
                updated: a.updated_at,
                version: a.current_version_id,
                pending: 0,
                unresolved: 0,
                word_count: latest.word_count,
                kind,
                canvas_id: a.canvas_id,
                sheet_workbook_id: a.sheet_workbook_id,
            };
            out.push(build_base_row(&pr, &BaseSpec::default(), now));
        }
        let mut conn = svc.pool.acquire().await.map_err(db)?;
        populate_base_covers(&mut conn, ws, &mut out, "").await?;
        Ok(out)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiki::test_support::setup;

    fn invalid(r: &Result<BaseSpec, AppError>) -> bool {
        matches!(r, Err(AppError::Invalid { .. }))
    }

    #[test]
    fn parse_json_spec() {
        let raw = r##"{
            "folder": "Writing/Chapters/",
            "tag": "#novel",
            "view": "board",
            "group_by": "status",
            "board_columns": ["Outline", "Drafting", "Done"],
            "cover_property": "cover",
            "limit": 50,
            "filters": [
                {"field": "word_count", "op": "gte", "value": 100},
                {"field": "status", "op": "neq", "value": "Archived"}
            ],
            "sort": [
                {"field": "chapter", "dir": "asc"},
                {"field": "updated_at", "dir": "desc"}
            ],
            "columns": [
                {"key": "title", "label": "Chapter"},
                {"key": "progress", "label": "Progress", "type": "computed", "formula": "target_pct(3000)"}
            ]
        }"##;
        let spec = parse_base_spec(raw).expect("parse");
        assert_eq!(spec.folder, "Writing/Chapters");
        assert_eq!(spec.tag, "novel");
        assert_eq!(spec.view, "board");
        assert_eq!(spec.group_by, "status");
        assert_eq!(spec.limit, 50);
        assert_eq!(spec.board_columns.len(), 3);
        assert_eq!(spec.board_columns[0], "Outline");
        assert_eq!(spec.filters.len(), 2);
        assert_eq!(spec.filters[0].op, "gte");
        assert_eq!(spec.sort.len(), 2);
        assert_eq!(spec.sort[1].dir, "desc");
        assert_eq!(spec.columns.len(), 2);
        assert_eq!(spec.columns[1].formula, "target_pct(3000)");
    }

    #[test]
    fn parse_yaml_spec() {
        let raw = r##"
folder: Campaign/NPCs
tag: "#umbra"
view: gallery
group_by: faction
cover_property: portrait
limit: 25
board_columns:
  - Guild
  - Crown
columns:
  - title
  - role
  - key: read_time
    label: Read Time
    type: computed
    formula: reading_minutes
filters:
  - field: role
    op: contains
    value: merchant
  - word_count >= 5
sort:
  - field: title
    dir: asc
  - "-updated_at"
"##;
        let spec = parse_base_spec(raw).expect("parse");
        assert_eq!(spec.folder, "Campaign/NPCs");
        assert_eq!(spec.tag, "umbra");
        assert_eq!(spec.view, "gallery");
        assert_eq!(spec.cover_property, "portrait");
        assert_eq!(spec.limit, 25);
        assert_eq!(spec.columns.len(), 3);
        assert_eq!(spec.columns[2].formula, "reading_minutes");
        assert_eq!(spec.filters.len(), 2);
        assert_eq!(spec.filters[1].field, "word_count");
        assert_eq!(spec.filters[1].op, "gte");
        assert_eq!(spec.sort.len(), 2);
        assert_eq!(spec.sort[1].field, "updated_at");
        assert_eq!(spec.sort[1].dir, "desc");
    }

    #[test]
    fn parse_validation_errors() {
        assert!(invalid(&parse_base_spec("view: timeline")));
        assert!(invalid(&parse_base_spec(
            "filters: [{field: status, op: eval_js, value: x}]"
        )));
        assert!(invalid(&parse_base_spec("{bad json")));
        assert_eq!(parse_base_spec("  ").expect("empty"), BaseSpec::default());
    }

    #[test]
    fn formulas_and_values() {
        assert!(is_known_formula("Target_Pct( 3.5 )"));
        assert!(!is_known_formula("nope"));
        assert_eq!(reading_minutes(250), 2);
        assert_eq!(humanize_column_key("read_time-x"), "Read Time X");
        assert_eq!(as_string(&json!(3.0)), "3");
        assert_eq!(as_string(&json!(["a", " ", "b"])), "a, b");
        assert!(parse_time("2024-01-02").is_some());
        assert!(parse_time("short").is_none());
        let n = |v: Value| Cell::J(v);
        assert_eq!(compare_values(&n(json!(2)), &n(json!(10))), Ordering::Less);
        assert!(values_equal(&n(json!(["Done", "x"])), &n(json!("done"))));
        assert!(values_equal(&n(json!(true)), &n(json!("TRUE"))));
        assert!(value_contains(&n(json!("Marcus")), &n(json!("mar"))));
    }

    #[tokio::test]
    async fn evaluate_base_filters_sort_computed_and_grouping() {
        let Some(e) = setup().await else { return };
        let words = |n: usize| "word ".repeat(n).trim().to_owned();
        let save = |path: &str, aud: &str, n: usize, props: Value| {
            let svc = e.svc.clone();
            let (ws, me) = (e.ws, e.me);
            let path = path.to_owned();
            let aud = aud.to_owned();
            let body = words(n);
            async move {
                let Value::Object(p) = props else {
                    panic!("props")
                };
                svc.save_as_user(
                    ws,
                    me,
                    Save {
                        path,
                        audience: aud,
                        body,
                        properties: Some(p),
                        ..Save::default()
                    },
                )
                .await
                .expect("save")
            }
        };
        let ch1 = save(
            "Novel/Chapter 1",
            "shared",
            250,
            json!({"status":"Done","chapter":1,"pov":"Elena","tags":["novel","act1"],
                   "cover":"/api/v1/knowledge/assets/11111111-1111-1111-1111-111111111111"}),
        )
        .await;
        let ch2 = save(
            "Novel/Chapter 2",
            "private",
            500,
            json!({"status":"Drafting","chapter":2,"pov":"Marcus","tags":["novel","act1"]}),
        )
        .await;
        save(
            "Novel/Chapter 3",
            "private",
            50,
            json!({"chapter":3,"tags":["novel","act2"]}),
        )
        .await;
        save(
            "Novel/Epilogue",
            "shared",
            100,
            json!({"status":"Revising","chapter":10,"tags":["novel"]}),
        )
        .await;

        let mut conn = e.pool().acquire().await.expect("conn");
        let res = pageview::person(
            e.me,
            evaluate_base(
                &mut conn,
                e.ws,
                BaseSpec {
                    folder: "Novel".into(),
                    view: "board".into(),
                    group_by: "status".into(),
                    board_columns: vec!["Outline".into(), "Drafting".into(), "Done".into()],
                    sort: vec![BaseSort {
                        field: "chapter".into(),
                        dir: "asc".into(),
                    }],
                    columns: vec![
                        BaseColumn {
                            key: "title".into(),
                            label: "Title".into(),
                            ..BaseColumn::default()
                        },
                        BaseColumn {
                            key: "progress".into(),
                            label: "Progress".into(),
                            r#type: "computed".into(),
                            formula: "target_pct(500)".into(),
                            ..BaseColumn::default()
                        },
                    ],
                    ..BaseSpec::default()
                },
            ),
        )
        .await
        .expect("evaluate");
        assert_eq!((res.total, res.rows.len()), (4, 4));
        assert_eq!(res.rows[0].id, ch1.note.id);
        assert_eq!(res.rows[1].id, ch2.note.id);
        assert_eq!(res.rows[3].title, "Epilogue");
        assert_eq!(res.rows[0].folder, "Novel");
        assert_eq!(res.rows[0].computed["reading_minutes"], json!(2));
        assert_eq!(res.rows[0].computed["progress"], json!(50));
        assert_eq!(res.rows[1].computed["progress"], json!(100));
        assert_eq!(
            res.rows[0].cover_url,
            "/api/v1/knowledge/assets/11111111-1111-1111-1111-111111111111"
        );
        let labels: Vec<&str> = res.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Outline", "Drafting", "Done", "Revising", "Unassigned"]
        );
        assert_eq!(res.groups[0].count, 0);
        assert_eq!(res.groups[1].count, 1);
        assert_eq!(res.groups[4].count, 1);

        let filt = |field: &str, op: &str, v: Value| BaseFilter {
            field: field.into(),
            op: op.into(),
            value: Some(v),
        };
        let filtered = pageview::person(
            e.me,
            evaluate_base(
                &mut conn,
                e.ws,
                BaseSpec {
                    folder: "Novel".into(),
                    filters: vec![
                        filt("tags", "has_tag", json!("act1")),
                        filt("word_count", "gt", json!(300)),
                        filt("pov", "contains", json!("mar")),
                    ],
                    ..BaseSpec::default()
                },
            ),
        )
        .await
        .expect("filtered");
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(filtered.rows[0].id, ch2.note.id);

        let run_res = pageview::run(evaluate_base(
            &mut conn,
            e.ws,
            BaseSpec {
                folder: "Novel".into(),
                ..BaseSpec::default()
            },
        ))
        .await
        .expect("run");
        assert_eq!(run_res.total, 2, "only shared pages for a run viewer");
        assert!(run_res.rows.iter().all(|r| r.audience != "private"));
    }

    #[tokio::test]
    async fn knowledge_bases_crud_and_bulk_update() {
        let Some(e) = setup().await else { return };
        let created = e
            .svc
            .create_base(
                e.ws,
                Some(e.me),
                BaseInput {
                    name: "Novel Tracker".into(),
                    description: "Chapters by status".into(),
                    folder: "Novel".into(),
                    view_type: "board".into(),
                    spec: BaseSpec {
                        group_by: "status".into(),
                        board_columns: vec!["Outline".into(), "Drafting".into(), "Done".into()],
                        ..BaseSpec::default()
                    },
                },
            )
            .await
            .expect("create");
        assert_eq!(created.view_type, "board");
        assert_eq!(created.spec.folder, "Novel");

        let list = e.svc.list_bases(e.ws).await.expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, created.id);
        let by_name = e
            .svc
            .get_base_by_name(e.ws, "novel tracker")
            .await
            .expect("by name");
        assert_eq!(by_name.id, created.id);
        let updated = e
            .svc
            .update_base(
                e.ws,
                created.id,
                BaseInput {
                    name: "Novel Board".into(),
                    view_type: "table".into(),
                    folder: "Novel".into(),
                    spec: BaseSpec {
                        limit: 40,
                        ..BaseSpec::default()
                    },
                    ..BaseInput::default()
                },
            )
            .await
            .expect("update");
        assert_eq!(
            (updated.name.as_str(), updated.view_type.as_str()),
            ("Novel Board", "table")
        );
        assert!(matches!(
            e.svc
                .update_base(
                    e.ws,
                    Uuid::new_v4(),
                    BaseInput {
                        name: "x".into(),
                        ..BaseInput::default()
                    }
                )
                .await,
            Err(AppError::NotFound)
        ));

        let mk = |path: &str, body: &str, props: Value| {
            let Value::Object(p) = props else {
                panic!("props")
            };
            Save {
                path: path.into(),
                body: body.into(),
                properties: Some(p),
                ..Save::default()
            }
        };
        let p1 = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                mk(
                    "Novel/Scene A",
                    "Hello world",
                    json!({"status":"Outline","legacy":"remove-me"}),
                ),
            )
            .await
            .expect("p1");
        let p2 = e
            .svc
            .save_as_user(
                e.ws,
                e.me,
                mk("Novel/Scene B", "Second scene", json!({"status":"Outline"})),
            )
            .await
            .expect("p2");
        let set = |v: Value| match v {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let rows = bulk_update_base_properties_as_user(
            &e.svc,
            e.ws,
            e.me,
            &[
                BasePropertyUpdate {
                    page_id: p1.note.id,
                    set: set(json!({"status":"Drafting","priority":1})),
                    unset: vec!["legacy".into()],
                },
                BasePropertyUpdate {
                    page_id: p2.note.id,
                    set: set(json!({"status":"Done"})),
                    unset: vec![],
                },
            ],
        )
        .await
        .expect("bulk");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].properties["status"], json!("Drafting"));
        assert!(!rows[0].properties.contains_key("legacy"));
        assert_eq!(rows[1].properties["status"], json!("Done"));
        assert!(matches!(
            bulk_update_base_properties_as_user(&e.svc, e.ws, e.me, &[]).await,
            Err(AppError::Invalid { .. })
        ));

        e.svc.delete_base(e.ws, created.id).await.expect("delete");
        assert!(matches!(
            e.svc.get_base(e.ws, created.id).await,
            Err(AppError::NotFound)
        ));
        assert!(matches!(
            e.svc.delete_base(e.ws, created.id).await,
            Err(AppError::NotFound)
        ));
    }
}
