//! Structured JSON/item path evaluation, filtering, sorting, and pagination,
//! ported from `server/internal/webparse/query.go`.

use std::cmp::Ordering;
use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{WebParseError, invalid};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
const MAX_REGEX_LENGTH: usize = 256;

/// A single generic predicate evaluated against each item.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Filter {
    pub field: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_sensitive: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Controls server-side projection, filtering, sorting, and slicing over an
/// array of structured items.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryOptions {
    #[serde(default)]
    pub fields: HashMap<String, String>,
    #[serde(default)]
    pub where_filters: Vec<Filter>,
    #[serde(default)]
    pub since_field: String,
    #[serde(default)]
    pub since: String,
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub search_fields: Vec<String>,
    #[serde(default)]
    pub sort_by: String,
    #[serde(default)]
    pub sort_order: String,
    #[serde(default)]
    pub limit: isize,
    #[serde(default)]
    pub offset: isize,
}

/// Bounded result of [`filter_and_project`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ItemsResult {
    pub items: Vec<Value>,
    pub total_items: usize,
    pub matched_items: usize,
    pub returned_items: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// Evaluates a dot/index/wildcard path expression with optional `|`-separated
/// fallback alternatives (e.g. `"publishedAt|updated_at"`, `"location.name"`,
/// `"tags[].name"`, `"items.0.id"`).
pub fn eval_path(root: &Value, expr: &str) -> Value {
    let expr = expr.trim();
    if expr.is_empty() {
        return root.clone();
    }
    for alt in expr.split('|') {
        let alt = alt.trim();
        if alt.is_empty() {
            continue;
        }
        let segs: Vec<&str> = alt.split('.').collect();
        let v = eval_single_path(root, &segs);
        if !is_empty_value(&v) {
            return v;
        }
    }
    Value::Null
}

fn eval_single_path(cur: &Value, segs: &[&str]) -> Value {
    if cur.is_null() || segs.is_empty() {
        return cur.clone();
    }
    let seg = segs[0];
    let rest = &segs[1..];

    if let Some(key) = seg.strip_suffix("[]") {
        let target = if key.is_empty() {
            cur.clone()
        } else {
            step_segment(cur, key)
        };
        let Value::Array(arr) = target else {
            return Value::Null;
        };
        let mut out = Vec::new();
        for elem in &arr {
            let got = eval_single_path(elem, rest);
            if got.is_null() {
                continue;
            }
            if let Value::Array(sub) = got {
                out.extend(sub);
            } else {
                out.push(got);
            }
        }
        if out.is_empty() {
            return Value::Null;
        }
        return Value::Array(out);
    }

    let next = step_segment(cur, seg);
    eval_single_path(&next, rest)
}

fn step_segment(cur: &Value, seg: &str) -> Value {
    match cur {
        Value::Object(map) => map.get(seg).cloned().unwrap_or(Value::Null),
        Value::Array(arr) => seg
            .parse::<usize>()
            .ok()
            .and_then(|idx| arr.get(idx))
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

pub(crate) fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

/// Parses common web timestamp representations (RFC3339, ISO-8601
/// date/datetime, RFC1123/822/2822, and Unix epoch seconds or milliseconds).
pub fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::Number(n) => n.as_f64().and_then(parse_epoch_number),
        Value::String(s) => parse_time_str(s),
        _ => None,
    }
}

pub fn parse_time_str(raw: &str) -> Option<DateTime<Utc>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<f64>()
        && let Some(t) = parse_epoch_number(n)
    {
        return Some(t);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(s) {
        return Some(dt.with_timezone(&Utc));
    }
    // Layouts matching Go's parseTime list.
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%d %H:%M:%S%#z",
        "%Y-%m-%d %H:%M:%S%z",
        "%a, %d %b %Y %H:%M:%S %Z",
        "%a, %d %b %Y %H:%M:%S GMT",
        "%a, %d %b %Y %H:%M:%S UTC",
        "%d %b %y %H:%M %z",
        "%d %b %y %H:%M %Z",
        "%A, %d-%b-%y %H:%M:%S %Z",
        "%a %b %e %H:%M:%S %Y",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    // Naive datetime layouts (assumed UTC, matching Go's time.Parse).
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%a, %d %b %Y %H:%M:%S GMT",
        "%a, %d %b %Y %H:%M:%S UTC",
        "%a %b %e %H:%M:%S %Y",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(ndt.and_utc());
        }
    }
    if let Ok(nd) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
        && let Some(ndt) = nd.and_hms_opt(0, 0, 0)
    {
        return Some(ndt.and_utc());
    }
    None
}

fn parse_epoch_number(n: f64) -> Option<DateTime<Utc>> {
    if n.is_nan() || n.is_infinite() {
        return None;
    }
    // Unix milliseconds (2001–2286)
    if (1e12..=1e15).contains(&n) {
        return DateTime::from_timestamp_millis(n as i64);
    }
    // Unix seconds (2001–2286)
    if (1e9..=1e11).contains(&n) {
        return DateTime::from_timestamp(n as i64, 0);
    }
    None
}

struct CompiledFilter {
    filter: Filter,
    re: Option<Regex>,
}

/// Runs the unified projection, filtering, sorting, and pagination pipeline
/// over `raw_items`.
pub fn filter_and_project(
    raw_items: &[Value],
    opts: &QueryOptions,
) -> Result<ItemsResult, WebParseError> {
    if opts.limit < 0 || (opts.limit as usize) > MAX_LIMIT {
        return Err(invalid(
            "limit",
            format!("must be between 1 and {MAX_LIMIT}"),
        ));
    }
    let limit = if opts.limit == 0 {
        DEFAULT_LIMIT
    } else {
        opts.limit as usize
    };
    if opts.offset < 0 {
        return Err(invalid("offset", "must be non-negative"));
    }
    let offset = opts.offset as usize;

    let mut sort_order = opts.sort_order.trim().to_ascii_lowercase();
    if !sort_order.is_empty() && sort_order != "asc" && sort_order != "desc" {
        return Err(invalid("sort_order", "must be asc or desc"));
    }

    let has_since = !opts.since.trim().is_empty();
    let since_time = if has_since {
        let Some(t) = parse_time_str(&opts.since) else {
            return Err(invalid(
                "since",
                "must be an ISO date (YYYY-MM-DD) or RFC3339 timestamp",
            ));
        };
        Some(t)
    } else {
        None
    };
    let since_field = if has_since && opts.since_field.trim().is_empty() {
        "published_at|updated_at|created_at|date"
    } else {
        opts.since_field.trim()
    };

    let mut compiled = Vec::with_capacity(opts.where_filters.len());
    for (i, f) in opts.where_filters.iter().enumerate() {
        let field = f.field.trim().to_string();
        let mut op = f.op.trim().to_ascii_lowercase();
        if field.is_empty() {
            return Err(invalid("where", format!("filter {i} requires field")));
        }
        if op == "match" {
            op = "regex".to_string();
        }
        let mut cf = CompiledFilter {
            filter: Filter {
                field,
                op: op.clone(),
                value: f.value.clone(),
                case_sensitive: f.case_sensitive,
            },
            re: None,
        };
        match op.as_str() {
            "eq" | "neq" | "contains" | "not_contains" | "gt" | "gte" | "lt" | "lte" | "exists"
            | "in" => {}
            "regex" => {
                let Some(pat) = f.value.as_ref().and_then(Value::as_str) else {
                    return Err(invalid(
                        "where",
                        format!("filter {i} regex requires non-empty string value"),
                    ));
                };
                if pat.trim().is_empty() {
                    return Err(invalid(
                        "where",
                        format!("filter {i} regex requires non-empty string value"),
                    ));
                }
                if pat.len() > MAX_REGEX_LENGTH {
                    return Err(invalid(
                        "where",
                        format!("filter {i} regex exceeds {MAX_REGEX_LENGTH} characters"),
                    ));
                }
                let full_pat = if f.case_sensitive {
                    pat.to_string()
                } else {
                    format!("(?i){pat}")
                };
                let re = Regex::new(&full_pat).map_err(|e| {
                    invalid("where", format!("filter {i} invalid regex: {e}"))
                })?;
                cf.re = Some(re);
            }
            _ => {
                return Err(invalid(
                    "where",
                    format!("filter {i} unsupported op {op:?}"),
                ));
            }
        }
        compiled.push(cf);
    }

    let search_query = opts.search.trim().to_ascii_lowercase();

    struct Row<'a> {
        raw: &'a Value,
        out: Value,
        proj: Option<Map<String, Value>>,
    }

    let mut matched: Vec<Row<'_>> = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        let (proj, out) = if !opts.fields.is_empty() {
            let mut m = Map::with_capacity(opts.fields.len());
            for (name, path) in &opts.fields {
                m.insert(name.clone(), eval_path(raw, path));
            }
            let out_val = Value::Object(m.clone());
            (Some(m), out_val)
        } else {
            (None, raw.clone())
        };

        let lookup = |field: &str| -> Value {
            if let Some(p) = &proj {
                if let Some(v) = p.get(field) {
                    return v.clone();
                }
                if field.contains('|') {
                    for alt in field.split('|') {
                        let alt = alt.trim();
                        if let Some(v) = p.get(alt)
                            && !is_empty_value(v)
                        {
                            return v.clone();
                        }
                    }
                }
            }
            eval_path(raw, field)
        };

        if let Some(since_t) = since_time {
            let val = lookup(since_field);
            let Some(tv) = parse_time(&val) else {
                continue;
            };
            if tv < since_t {
                continue;
            }
        }

        if !compiled
            .iter()
            .all(|cf| eval_filter(cf, &lookup(&cf.filter.field)))
        {
            continue;
        }

        if !search_query.is_empty()
            && !matches_search(&search_query, &opts.search_fields, &out, &lookup)
        {
            continue;
        }

        matched.push(Row { raw, out, proj });
    }

    let sort_by = opts.sort_by.trim();
    if !sort_by.is_empty() && matched.len() > 1 {
        let key_for = |r: &Row<'_>| -> Value {
            if let Some(p) = &r.proj
                && let Some(v) = p.get(sort_by)
            {
                return v.clone();
            }
            eval_path(r.raw, sort_by)
        };
        if sort_order.is_empty() {
            sort_order = "asc".to_string();
            for r in &matched {
                let v = key_for(r);
                if v.is_null() {
                    continue;
                }
                if parse_time(&v).is_some() || to_float(&v).is_some() {
                    sort_order = "desc".to_string();
                }
                break;
            }
        }
        let desc = sort_order == "desc";
        matched.sort_by(|a_row, b_row| {
            let a = key_for(a_row);
            let b = key_for(b_row);
            let a_empty = is_empty_value(&a);
            let b_empty = is_empty_value(&b);
            match (a_empty, b_empty) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater, // missing values always last
                (false, true) => Ordering::Less,
                (false, false) => {
                    let cmp = compare_values(&a, &b);
                    if desc { cmp.reverse() } else { cmp }
                }
            }
        });
    }

    let total_matched = matched.len();
    let start = offset.min(total_matched);
    let end = (start + limit).min(total_matched);
    let items: Vec<Value> = matched
        .into_iter()
        .skip(start)
        .take(end - start)
        .map(|r| r.out)
        .collect();
    let returned_items = items.len();

    Ok(ItemsResult {
        items,
        total_items: raw_items.len(),
        matched_items: total_matched,
        returned_items,
        truncated: end < total_matched,
    })
}

fn eval_filter(cf: &CompiledFilter, actual: &Value) -> bool {
    let want = cf.filter.value.as_ref().unwrap_or(&Value::Null);
    match cf.filter.op.as_str() {
        "exists" => {
            let expected = want.as_bool().unwrap_or(true);
            (!is_empty_value(actual)) == expected
        }
        "eq" => values_equal(actual, want, cf.filter.case_sensitive),
        "neq" => !values_equal(actual, want, cf.filter.case_sensitive),
        "contains" => value_contains(actual, want, cf.filter.case_sensitive),
        "not_contains" => !value_contains(actual, want, cf.filter.case_sensitive),
        "regex" => cf
            .re
            .as_ref()
            .is_some_and(|re| value_matches_regex(actual, re)),
        "in" => {
            let Value::Array(arr) = want else {
                return false;
            };
            arr.iter()
                .any(|elem| values_equal(actual, elem, cf.filter.case_sensitive))
        }
        "gt" | "gte" | "lt" | "lte" => {
            if is_empty_value(actual) || want.is_null() {
                return false;
            }
            let cmp = compare_values(actual, want);
            match cf.filter.op.as_str() {
                "gt" => cmp == Ordering::Greater,
                "gte" => cmp != Ordering::Less,
                "lt" => cmp == Ordering::Less,
                "lte" => cmp != Ordering::Greater,
                _ => false,
            }
        }
        _ => false,
    }
}

fn values_equal(actual: &Value, want: &Value, case_sensitive: bool) -> bool {
    if actual.is_null() || want.is_null() {
        return actual.is_null() && want.is_null();
    }
    if let Value::Array(arr) = actual {
        return arr
            .iter()
            .any(|elem| values_equal(elem, want, case_sensitive));
    }
    if let Value::Bool(ab) = actual {
        if let Value::Bool(wb) = want {
            return ab == wb;
        }
        if let Value::String(ws) = want {
            return ab.to_string() == ws.trim().to_ascii_lowercase();
        }
        return false;
    }
    if let (Some(af), Some(wf)) = (to_float(actual), to_float(want)) {
        return af == wf;
    }
    let as_ = scalar_string(actual);
    let ws = scalar_string(want);
    if !case_sensitive {
        as_.to_lowercase() == ws.to_lowercase()
    } else {
        as_ == ws
    }
}

fn value_contains(actual: &Value, want: &Value, case_sensitive: bool) -> bool {
    if actual.is_null() || want.is_null() {
        return false;
    }
    if let Value::Array(arr) = actual {
        return arr
            .iter()
            .any(|elem| value_contains(elem, want, case_sensitive));
    }
    let hay = scalar_string(actual);
    let needle = scalar_string(want);
    if needle.is_empty() {
        return true;
    }
    if !case_sensitive {
        hay.to_lowercase().contains(&needle.to_lowercase())
    } else {
        hay.contains(&needle)
    }
}

fn value_matches_regex(actual: &Value, re: &Regex) -> bool {
    if actual.is_null() {
        return false;
    }
    if let Value::Array(arr) = actual {
        return arr.iter().any(|elem| value_matches_regex(elem, re));
    }
    re.is_match(&scalar_string(actual))
}

fn matches_search(
    query: &str,
    fields: &[String],
    item: &Value,
    lookup: &dyn Fn(&str) -> Value,
) -> bool {
    if !fields.is_empty() {
        return fields.iter().any(|f| contains_text(&lookup(f), query));
    }
    contains_text(item, query)
}

fn contains_text(v: &Value, lower_query: &str) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => s.to_lowercase().contains(lower_query),
        Value::Array(arr) => arr.iter().any(|e| contains_text(e, lower_query)),
        Value::Object(map) => map.values().any(|val| contains_text(val, lower_query)),
        other => scalar_string(other).to_lowercase().contains(lower_query),
    }
}

fn compare_values(a: &Value, b: &Value) -> Ordering {
    if let (Some(at), Some(bt)) = (parse_time(a), parse_time(b)) {
        return at.cmp(&bt);
    }
    if let (Some(af), Some(bf)) = (to_float(a), to_float(b))
        && let Some(ord) = af.partial_cmp(&bf)
    {
        return ord;
    }
    scalar_string(a)
        .to_lowercase()
        .cmp(&scalar_string(b).to_lowercase())
}

fn to_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn scalar_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
