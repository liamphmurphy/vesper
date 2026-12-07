//! Pure domain logic helpers for Knowledge Bases (filtering, sorting, grouping, cell updates).
//! Mirrors `KnowledgeBaseLogic` & `KnowledgeBasesAPI` path helpers in `macos/Sources/VesperCore/API/KnowledgeBasesAPI.swift`.

use crate::domains::knowledge::core::types::{natural_standard_cmp, percent_encode_unreserved};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

const READ_ONLY_BUILT_IN_KEYS: &[&str] = &[
    "title",
    "path",
    "folder",
    "audience",
    "summary",
    "kind",
    "word_count",
    "updated_at",
    "pending",
    "unresolved",
];

// MARK: - Wire Models

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseFilterWire {
    #[serde(default)]
    pub field: String,
    #[serde(default = "default_eq")]
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

fn default_eq() -> String {
    "eq".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseSortWire {
    #[serde(default = "default_title")]
    pub field: String,
    #[serde(default = "default_asc")]
    pub dir: String,
}

fn default_title() -> String {
    "title".to_string()
}

fn default_asc() -> String {
    "asc".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseColumnWire {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_text")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

fn default_text() -> String {
    "text".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseSpecWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<Vec<KnowledgeBaseFilterWire>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<Vec<KnowledgeBaseSortWire>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<KnowledgeBaseColumnWire>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseRowWire {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default = "default_document")]
    pub kind: String,
    #[serde(default)]
    pub properties: BTreeMap<String, Value>,
    #[serde(default)]
    pub computed: BTreeMap<String, Value>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub unresolved: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

fn default_private() -> String {
    "private".to_string()
}

fn default_document() -> String {
    "document".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseBoardGroupWire {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub rows: Vec<KnowledgeBaseRowWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseQueryResultWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_table")]
    pub view_type: String,
    #[serde(default)]
    pub spec: KnowledgeBaseSpecWire,
    #[serde(default)]
    pub columns: Vec<KnowledgeBaseColumnWire>,
    #[serde(default)]
    pub discovered_properties: Vec<String>,
    #[serde(default)]
    pub rows: Vec<KnowledgeBaseRowWire>,
    #[serde(default)]
    pub groups: Vec<KnowledgeBaseBoardGroupWire>,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub has_more: bool,
}

fn default_table() -> String {
    "table".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeBaseCellUpdateWire {
    pub page_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unset: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewTypeMetaOutput {
    pub label: String,
    pub sf_symbol: String,
}

// MARK: - Core Logic

pub fn view_type_meta(view_type: &str) -> ViewTypeMetaOutput {
    match view_type {
        "board" => ViewTypeMetaOutput {
            label: "Board".to_string(),
            sf_symbol: "rectangle.split.3x1".to_string(),
        },
        "gallery" => ViewTypeMetaOutput {
            label: "Gallery".to_string(),
            sf_symbol: "square.grid.2x2".to_string(),
        },
        _ => ViewTypeMetaOutput {
            label: "Table".to_string(),
            sf_symbol: "tablecells".to_string(),
        },
    }
}

pub fn is_editable_column(column: &KnowledgeBaseColumnWire) -> bool {
    if column.r#type == "computed" {
        return false;
    }
    !READ_ONLY_BUILT_IN_KEYS.contains(&column.key.as_str())
}

pub fn cell_value(row: &KnowledgeBaseRowWire, column: &KnowledgeBaseColumnWire) -> Option<Value> {
    if column.r#type == "computed"
        && let Some(comp) = row.computed.get(&column.key)
    {
        return Some(comp.clone());
    }
    match column.key.as_str() {
        "title" => Some(Value::String(row.title.clone())),
        "path" => Some(Value::String(row.path.clone())),
        "folder" => Some(Value::String(row.folder.clone())),
        "audience" => Some(Value::String(row.audience.clone())),
        "summary" => Some(Value::String(row.summary.clone())),
        "kind" => Some(Value::String(row.kind.clone())),
        "tags" => Some(Value::Array(
            row.tags.iter().cloned().map(Value::String).collect(),
        )),
        "word_count" => Some(Value::Number(Number::from(row.word_count))),
        "pending" => Some(Value::Number(Number::from(row.pending))),
        "unresolved" => Some(Value::Number(Number::from(row.unresolved))),
        "updated_at" => Some(Value::String(row.updated_at.clone())),
        _ => row
            .computed
            .get(&column.key)
            .or_else(|| row.properties.get(&column.key))
            .cloned(),
    }
}

pub fn format_value(value: Option<&Value>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(d) = n.as_f64() {
                if d.is_finite() && d == d.round() && d.abs() < 1e15 {
                    (d as i64).to_string()
                } else {
                    d.to_string()
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| format_value(Some(item)))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => serde_json::to_string(map).unwrap_or_else(|_| "{}".to_string()),
    }
}

pub fn numeric_value(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn bool_value(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|d| d != 0.0),
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "1" | "on"
        ),
        _ => false,
    }
}

pub fn tag_values(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let s = format_value(Some(item));
                let cleaned = s.trim().trim_start_matches('#');
                if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned.to_string())
                }
            })
            .collect(),
        Value::String(s) => s
            .split(',')
            .filter_map(|part| {
                let cleaned = part.trim().trim_start_matches('#');
                if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned.to_string())
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn target_percentage(row: &KnowledgeBaseRowWire, column_key: &str) -> Option<f64> {
    let raw = row
        .computed
        .get(column_key)
        .or_else(|| row.properties.get(column_key))?;
    let num = numeric_value(Some(raw))?;
    if !num.is_finite() {
        return None;
    }
    Some(num.clamp(0.0, 100.0))
}

pub fn parse_edit_value(raw: &str, column_type: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    match column_type.to_ascii_lowercase().as_str() {
        "checkbox" | "bool" | "boolean" => {
            let b = matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "true" | "yes" | "1" | "on" | "x"
            );
            Some(Value::Bool(b))
        }
        "number" | "int" | "float" => {
            if let Ok(i) = trimmed.parse::<i64>() {
                return Some(Value::Number(Number::from(i)));
            }
            if let Ok(d) = trimmed.parse::<f64>()
                && let Some(n) = Number::from_f64(d)
            {
                return Some(Value::Number(n));
            }
            Some(Value::String(trimmed.to_string()))
        }
        "tags" => {
            let tags: Vec<Value> = trimmed
                .split(',')
                .filter_map(|part| {
                    let clean = part.trim().trim_start_matches('#');
                    if clean.is_empty() {
                        None
                    } else {
                        Some(Value::String(clean.to_string()))
                    }
                })
                .collect();
            if tags.is_empty() {
                None
            } else {
                Some(Value::Array(tags))
            }
        }
        "date" | "select" => Some(Value::String(trimmed.to_string())),
        _ => {
            if let Ok(i) = trimmed.parse::<i64>() {
                return Some(Value::Number(Number::from(i)));
            }
            if trimmed.contains('.')
                && let Ok(d) = trimmed.parse::<f64>()
                && let Some(n) = Number::from_f64(d)
            {
                return Some(Value::Number(n));
            }
            match trimmed.to_ascii_lowercase().as_str() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => Some(Value::String(trimmed.to_string())),
            }
        }
    }
}

pub fn filter_rows(rows: &[KnowledgeBaseRowWire], query: &str) -> Vec<KnowledgeBaseRowWire> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|row| {
            if row.title.to_lowercase().contains(&q)
                || row.path.to_lowercase().contains(&q)
                || row.folder.to_lowercase().contains(&q)
                || row.summary.to_lowercase().contains(&q)
                || row.tags.iter().any(|t| t.to_lowercase().contains(&q))
            {
                return true;
            }
            row.properties
                .values()
                .any(|v| format_value(Some(v)).to_lowercase().contains(&q))
        })
        .cloned()
        .collect()
}

pub fn filter_groups(
    groups: &[KnowledgeBaseBoardGroupWire],
    query: &str,
) -> Vec<KnowledgeBaseBoardGroupWire> {
    let q = query.trim();
    if q.is_empty() {
        return groups.to_vec();
    }
    groups
        .iter()
        .map(|group| {
            let filtered = filter_rows(&group.rows, q);
            KnowledgeBaseBoardGroupWire {
                key: group.key.clone(),
                label: group.label.clone(),
                count: filtered.len() as i64,
                rows: filtered,
            }
        })
        .collect()
}

pub fn sort_rows(
    rows: &[KnowledgeBaseRowWire],
    sort: &KnowledgeBaseSortWire,
    columns: &[KnowledgeBaseColumnWire],
) -> Vec<KnowledgeBaseRowWire> {
    let fallback_col = KnowledgeBaseColumnWire {
        key: sort.field.clone(),
        label: sort.field.clone(),
        r#type: "text".to_string(),
        formula: None,
        width: None,
        hidden: None,
    };
    let col = columns
        .iter()
        .find(|c| c.key == sort.field)
        .unwrap_or(&fallback_col);
    let ascending = !sort.dir.eq_ignore_ascii_case("desc");

    let mut out = rows.to_vec();
    out.sort_by(|lhs, rhs| {
        let lv = cell_value(lhs, col);
        let rv = cell_value(rhs, col);
        if let (Some(ln), Some(rn)) = (numeric_value(lv.as_ref()), numeric_value(rv.as_ref()))
            && let Some(ord) = ln.partial_cmp(&rn)
            && ord != Ordering::Equal
        {
            return if ascending { ord } else { ord.reverse() };
        }
        let ls = format_value(lv.as_ref());
        let rs = format_value(rv.as_ref());
        let ord = natural_standard_cmp(&ls, &rs);
        if ord != Ordering::Equal {
            return if ascending { ord } else { ord.reverse() };
        }
        lhs.id.cmp(&rhs.id)
    });
    out
}

pub fn select_options(
    key: &str,
    rows: &[KnowledgeBaseRowWire],
    board_columns: Option<&[String]>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(presets) = board_columns {
        for preset in presets {
            let trimmed = preset.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    for row in rows {
        if let Some(val) = row.properties.get(key) {
            let text = format_value(Some(val));
            let trimmed = text.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

pub fn group_by_options(result: &KnowledgeBaseQueryResultWire) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for prop in &result.discovered_properties {
        let trimmed = prop.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    for builtin in ["audience", "folder"] {
        if seen.insert(builtin.to_string()) {
            out.push(builtin.to_string());
        }
    }
    out
}

pub fn apply_cell_update(
    result: &KnowledgeBaseQueryResultWire,
    page_id: &str,
    key: &str,
    value: Option<&Value>,
) -> KnowledgeBaseQueryResultWire {
    let mut next = result.clone();

    let mutate_row = |row: &mut KnowledgeBaseRowWire| {
        if let Some(val) = value {
            if !val.is_null() {
                row.properties.insert(key.to_string(), val.clone());
            } else {
                row.properties.remove(key);
            }
        } else {
            row.properties.remove(key);
        }
        if key == "tags" {
            row.tags = tag_values(value);
        }
    };

    if let Some(row) = next.rows.iter_mut().find(|r| r.id == page_id) {
        mutate_row(row);
    }

    if let Some(group_by) = next.spec.group_by.as_deref()
        && !group_by.is_empty()
        && group_by == key
    {
        let target_key = format_value(value).trim().to_string();
        return move_card(&next, page_id, &target_key, key);
    }

    for group in &mut next.groups {
        if let Some(row) = group.rows.iter_mut().find(|r| r.id == page_id) {
            mutate_row(row);
        }
    }
    next
}

pub fn move_card(
    result: &KnowledgeBaseQueryResultWire,
    row_id: &str,
    target_group_key: &str,
    group_by_field: &str,
) -> KnowledgeBaseQueryResultWire {
    let mut next = result.clone();
    let clean_target = target_group_key.trim();
    let is_unset = clean_target.is_empty() || clean_target == "__empty__";

    let mut moved_row: Option<KnowledgeBaseRowWire> = None;
    if let Some(row) = next.rows.iter_mut().find(|r| r.id == row_id) {
        if is_unset {
            row.properties.remove(group_by_field);
        } else {
            row.properties.insert(
                group_by_field.to_string(),
                Value::String(clean_target.to_string()),
            );
        }
        moved_row = Some(row.clone());
    }

    for group in &mut next.groups {
        if let Some(pos) = group.rows.iter().position(|r| r.id == row_id) {
            let mut removed = group.rows.remove(pos);
            group.count = group.rows.len() as i64;
            if moved_row.is_none() {
                if is_unset {
                    removed.properties.remove(group_by_field);
                } else {
                    removed.properties.insert(
                        group_by_field.to_string(),
                        Value::String(clean_target.to_string()),
                    );
                }
                moved_row = Some(removed);
            }
        }
    }

    let Some(updated_row) = moved_row else {
        return next;
    };

    let dest_key = if is_unset { "" } else { clean_target };
    if let Some(dest) = next
        .groups
        .iter_mut()
        .find(|g| g.key == dest_key || (is_unset && (g.key.is_empty() || g.key == "__empty__")))
    {
        dest.rows.push(updated_row);
        dest.count = dest.rows.len() as i64;
    } else {
        let label = if is_unset {
            "Uncategorized".to_string()
        } else {
            clean_target.to_string()
        };
        next.groups.push(KnowledgeBaseBoardGroupWire {
            key: dest_key.to_string(),
            label,
            count: 1,
            rows: vec![updated_row],
        });
    }

    next
}

pub fn cell_update_for_move(
    row_id: &str,
    target_group_key: &str,
    group_by_field: &str,
) -> KnowledgeBaseCellUpdateWire {
    let clean_target = target_group_key.trim();
    if clean_target.is_empty() || clean_target == "__empty__" {
        KnowledgeBaseCellUpdateWire {
            page_id: row_id.to_string(),
            set: None,
            unset: Some(vec![group_by_field.to_string()]),
        }
    } else {
        let mut set = BTreeMap::new();
        set.insert(
            group_by_field.to_string(),
            Value::String(clean_target.to_string()),
        );
        KnowledgeBaseCellUpdateWire {
            page_id: row_id.to_string(),
            set: Some(set),
            unset: None,
        }
    }
}

pub fn build_base_path(route: &str, id: Option<&str>) -> Option<String> {
    let esc = id.map(percent_encode_unreserved).unwrap_or_default();
    let path = match route {
        "base" => format!("/knowledge/bases/{esc}"),
        "base_rows" => format!("/knowledge/bases/{esc}/rows"),
        _ => return None,
    };
    Some(path)
}

// MARK: - Typed UniFFI exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnBaseViewTypeMeta {
    pub label: String,
    pub sf_symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnBaseColumn {
    pub key: String,
    pub label: String,
    pub col_type: String,
    pub formula: Option<String>,
    pub width: Option<i64>,
    pub hidden: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnBaseCellUpdateForMove {
    pub page_id: String,
    pub set_key: Option<String>,
    pub set_value: Option<String>,
    pub unset: Option<Vec<String>>,
}

#[uniffi::export]
pub fn kn_base_view_type_meta(view_type: String) -> KnBaseViewTypeMeta {
    let meta = view_type_meta(&view_type);
    KnBaseViewTypeMeta {
        label: meta.label,
        sf_symbol: meta.sf_symbol,
    }
}

#[uniffi::export]
pub fn kn_base_build_path(route: String, id: Option<String>) -> Option<String> {
    build_base_path(&route, id.as_deref())
}

#[uniffi::export]
pub fn kn_base_is_editable_column(key: String, col_type: String) -> bool {
    let col = KnowledgeBaseColumnWire {
        key,
        label: String::new(),
        r#type: col_type,
        formula: None,
        width: None,
        hidden: None,
    };
    is_editable_column(&col)
}

#[uniffi::export]
pub fn kn_base_cell_value(row_json: String, col_key: String, col_type: String) -> Option<String> {
    let row: KnowledgeBaseRowWire = serde_json::from_str(&row_json).ok()?;
    let col = KnowledgeBaseColumnWire {
        key: col_key,
        label: String::new(),
        r#type: col_type,
        formula: None,
        width: None,
        hidden: None,
    };
    let val = cell_value(&row, &col)?;
    serde_json::to_string(&val).ok()
}

#[uniffi::export]
pub fn kn_base_format_value(value_json: Option<String>) -> String {
    let val: Option<Value> = value_json.and_then(|s| serde_json::from_str(&s).ok());
    format_value(val.as_ref())
}

#[uniffi::export]
pub fn kn_base_numeric_value(value_json: Option<String>) -> Option<f64> {
    let val: Option<Value> = value_json.and_then(|s| serde_json::from_str(&s).ok());
    numeric_value(val.as_ref())
}

#[uniffi::export]
pub fn kn_base_bool_value(value_json: Option<String>) -> bool {
    let val: Option<Value> = value_json.and_then(|s| serde_json::from_str(&s).ok());
    bool_value(val.as_ref())
}

#[uniffi::export]
pub fn kn_base_tag_values(value_json: Option<String>) -> Vec<String> {
    let val: Option<Value> = value_json.and_then(|s| serde_json::from_str(&s).ok());
    tag_values(val.as_ref())
}

#[uniffi::export]
pub fn kn_base_target_percentage(row_json: String, column_key: String) -> Option<f64> {
    let row: KnowledgeBaseRowWire = serde_json::from_str(&row_json).ok()?;
    target_percentage(&row, &column_key)
}

#[uniffi::export]
pub fn kn_base_parse_edit_value(raw: String, column_type: String) -> Option<String> {
    let val = parse_edit_value(&raw, &column_type)?;
    serde_json::to_string(&val).ok()
}

#[uniffi::export]
pub fn kn_base_filter_rows(rows_json: String, query: String) -> String {
    let rows: Vec<KnowledgeBaseRowWire> = match serde_json::from_str(&rows_json) {
        Ok(r) => r,
        Err(_) => return rows_json,
    };
    let filtered = filter_rows(&rows, &query);
    serde_json::to_string(&filtered).unwrap_or(rows_json)
}

#[uniffi::export]
pub fn kn_base_filter_groups(groups_json: String, query: String) -> String {
    let groups: Vec<KnowledgeBaseBoardGroupWire> = match serde_json::from_str(&groups_json) {
        Ok(g) => g,
        Err(_) => return groups_json,
    };
    let filtered = filter_groups(&groups, &query);
    serde_json::to_string(&filtered).unwrap_or(groups_json)
}

#[uniffi::export]
pub fn kn_base_sort_rows(
    rows_json: String,
    sort_field: String,
    sort_dir: String,
    columns: Vec<KnBaseColumn>,
) -> String {
    let rows: Vec<KnowledgeBaseRowWire> = match serde_json::from_str(&rows_json) {
        Ok(r) => r,
        Err(_) => return rows_json,
    };
    let sort = KnowledgeBaseSortWire {
        field: sort_field,
        dir: sort_dir,
    };
    let cols: Vec<KnowledgeBaseColumnWire> = columns
        .into_iter()
        .map(|c| KnowledgeBaseColumnWire {
            key: c.key,
            label: c.label,
            r#type: c.col_type,
            formula: c.formula,
            width: c.width,
            hidden: c.hidden,
        })
        .collect();
    let sorted = sort_rows(&rows, &sort, &cols);
    serde_json::to_string(&sorted).unwrap_or(rows_json)
}

#[uniffi::export]
pub fn kn_base_select_options(
    key: String,
    rows_json: String,
    board_columns: Option<Vec<String>>,
) -> Vec<String> {
    let rows: Vec<KnowledgeBaseRowWire> = serde_json::from_str(&rows_json).unwrap_or_default();
    select_options(&key, &rows, board_columns.as_deref())
}

#[uniffi::export]
pub fn kn_base_group_by_options(discovered_properties: Vec<String>) -> Vec<String> {
    let stub = KnowledgeBaseQueryResultWire {
        base_id: None,
        name: None,
        view_type: "table".to_string(),
        spec: KnowledgeBaseSpecWire::default(),
        columns: Vec::new(),
        discovered_properties,
        rows: Vec::new(),
        groups: Vec::new(),
        total: 0,
        has_more: false,
    };
    group_by_options(&stub)
}

#[uniffi::export]
pub fn kn_base_apply_cell_update(
    result_json: String,
    page_id: String,
    key: String,
    value_json: Option<String>,
) -> String {
    let result: KnowledgeBaseQueryResultWire = match serde_json::from_str(&result_json) {
        Ok(r) => r,
        Err(_) => return result_json,
    };
    let val: Option<Value> = value_json.and_then(|s| serde_json::from_str(&s).ok());
    let updated = apply_cell_update(&result, &page_id, &key, val.as_ref());
    serde_json::to_string(&updated).unwrap_or(result_json)
}

#[uniffi::export]
pub fn kn_base_move_card(
    result_json: String,
    row_id: String,
    target_group_key: String,
    group_by_field: String,
) -> String {
    let result: KnowledgeBaseQueryResultWire = match serde_json::from_str(&result_json) {
        Ok(r) => r,
        Err(_) => return result_json,
    };
    let updated = move_card(&result, &row_id, &target_group_key, &group_by_field);
    serde_json::to_string(&updated).unwrap_or(result_json)
}

#[uniffi::export]
pub fn kn_base_cell_update_for_move(
    row_id: String,
    target_group_key: String,
    group_by_field: String,
) -> KnBaseCellUpdateForMove {
    let wire = cell_update_for_move(&row_id, &target_group_key, &group_by_field);
    let (set_key, set_value) = wire
        .set
        .and_then(|map| map.into_iter().next())
        .and_then(|(k, v)| match v {
            Value::String(s) => Some((Some(k), Some(s))),
            _ => None,
        })
        .unwrap_or((None, None));
    KnBaseCellUpdateForMove {
        page_id: wire.page_id,
        set_key,
        set_value,
        unset: wire.unset,
    }
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
struct ViewTypeInput {
    view_type: String,
}

#[derive(Debug, Deserialize)]
struct ColumnInput {
    column: KnowledgeBaseColumnWire,
}

#[derive(Debug, Deserialize)]
struct CellValueInput {
    row: KnowledgeBaseRowWire,
    column: KnowledgeBaseColumnWire,
}

#[derive(Debug, Deserialize)]
struct ValueInput {
    value: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct TargetPctInput {
    row: KnowledgeBaseRowWire,
    #[serde(default = "default_target_pct")]
    column_key: String,
}

fn default_target_pct() -> String {
    "target_pct".to_string()
}

#[derive(Debug, Deserialize)]
struct ParseEditValueInput {
    raw: String,
    column_type: String,
}

#[derive(Debug, Deserialize)]
struct FilterRowsInput {
    rows: Vec<KnowledgeBaseRowWire>,
    query: String,
}

#[derive(Debug, Deserialize)]
struct FilterGroupsInput {
    groups: Vec<KnowledgeBaseBoardGroupWire>,
    query: String,
}

#[derive(Debug, Deserialize)]
struct SortRowsInput {
    rows: Vec<KnowledgeBaseRowWire>,
    sort: KnowledgeBaseSortWire,
    #[serde(default)]
    columns: Vec<KnowledgeBaseColumnWire>,
}

#[derive(Debug, Deserialize)]
struct SelectOptionsInput {
    key: String,
    rows: Vec<KnowledgeBaseRowWire>,
    board_columns: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct GroupByOptionsInput {
    result: KnowledgeBaseQueryResultWire,
}

#[derive(Debug, Deserialize)]
struct ApplyCellUpdateInput {
    result: KnowledgeBaseQueryResultWire,
    page_id: String,
    key: String,
    value: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct MoveCardInput {
    result: KnowledgeBaseQueryResultWire,
    row_id: String,
    target_group_key: String,
    group_by_field: String,
}

#[derive(Debug, Deserialize)]
struct CellUpdateForMoveInput {
    row_id: String,
    target_group_key: String,
    group_by_field: String,
}

#[derive(Debug, Deserialize)]
struct BasePathInput {
    route: String,
    id: Option<String>,
}

#[derive(Debug, Serialize)]
struct BoolOut {
    value: bool,
}

#[derive(Debug, Serialize)]
struct StringOut {
    value: String,
}

#[derive(Debug, Serialize)]
struct OptValueOut {
    value: Option<Value>,
}

#[derive(Debug, Serialize)]
struct OptDoubleOut {
    value: Option<f64>,
}

#[derive(Debug, Serialize)]
struct StringsOut {
    values: Vec<String>,
}

#[derive(Debug, Serialize)]
struct RowsOut {
    rows: Vec<KnowledgeBaseRowWire>,
}

#[derive(Debug, Serialize)]
struct GroupsOut {
    groups: Vec<KnowledgeBaseBoardGroupWire>,
}

pub fn handle(op: &str, input_json: &str) -> Option<String> {
    match op {
        "bases.view_type_meta" => {
            let input: ViewTypeInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&view_type_meta(&input.view_type)).ok()
        }
        "bases.is_editable_column" => {
            let input: ColumnInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: is_editable_column(&input.column),
            })
            .ok()
        }
        "bases.cell_value" => {
            let input: CellValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptValueOut {
                value: cell_value(&input.row, &input.column),
            })
            .ok()
        }
        "bases.format_value" => {
            let input: ValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: format_value(input.value.as_ref()),
            })
            .ok()
        }
        "bases.numeric_value" => {
            let input: ValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptDoubleOut {
                value: numeric_value(input.value.as_ref()),
            })
            .ok()
        }
        "bases.bool_value" => {
            let input: ValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&BoolOut {
                value: bool_value(input.value.as_ref()),
            })
            .ok()
        }
        "bases.tag_values" => {
            let input: ValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: tag_values(input.value.as_ref()),
            })
            .ok()
        }
        "bases.target_percentage" => {
            let input: TargetPctInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptDoubleOut {
                value: target_percentage(&input.row, &input.column_key),
            })
            .ok()
        }
        "bases.parse_edit_value" => {
            let input: ParseEditValueInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&OptValueOut {
                value: parse_edit_value(&input.raw, &input.column_type),
            })
            .ok()
        }
        "bases.filter_rows" => {
            let input: FilterRowsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&RowsOut {
                rows: filter_rows(&input.rows, &input.query),
            })
            .ok()
        }
        "bases.filter_groups" => {
            let input: FilterGroupsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&GroupsOut {
                groups: filter_groups(&input.groups, &input.query),
            })
            .ok()
        }
        "bases.sort_rows" => {
            let input: SortRowsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&RowsOut {
                rows: sort_rows(&input.rows, &input.sort, &input.columns),
            })
            .ok()
        }
        "bases.select_options" => {
            let input: SelectOptionsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: select_options(&input.key, &input.rows, input.board_columns.as_deref()),
            })
            .ok()
        }
        "bases.group_by_options" => {
            let input: GroupByOptionsInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringsOut {
                values: group_by_options(&input.result),
            })
            .ok()
        }
        "bases.apply_cell_update" => {
            let input: ApplyCellUpdateInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&apply_cell_update(
                &input.result,
                &input.page_id,
                &input.key,
                input.value.as_ref(),
            ))
            .ok()
        }
        "bases.move_card" => {
            let input: MoveCardInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&move_card(
                &input.result,
                &input.row_id,
                &input.target_group_key,
                &input.group_by_field,
            ))
            .ok()
        }
        "bases.cell_update_for_move" => {
            let input: CellUpdateForMoveInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&cell_update_for_move(
                &input.row_id,
                &input.target_group_key,
                &input.group_by_field,
            ))
            .ok()
        }
        "bases.build_path" => {
            let input: BasePathInput = serde_json::from_str(input_json).ok()?;
            let value = build_base_path(&input.route, input.id.as_deref())?;
            serde_json::to_string(&StringOut { value }).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_row(id: &str, title: &str, status: &str, words: i64) -> KnowledgeBaseRowWire {
        let mut props = BTreeMap::new();
        props.insert("status".to_string(), json!(status));
        KnowledgeBaseRowWire {
            id: id.to_string(),
            title: title.to_string(),
            path: format!("Notes/{title}"),
            folder: "Notes".to_string(),
            audience: "private".to_string(),
            summary: String::new(),
            kind: "document".to_string(),
            properties: props,
            computed: BTreeMap::new(),
            tags: vec!["work".to_string()],
            word_count: words,
            pending: 0,
            unresolved: 0,
            cover_url: None,
            updated_at: String::new(),
            version_id: None,
        }
    }

    #[test]
    fn test_parse_edit_value_across_column_types() {
        assert_eq!(parse_edit_value("   ", "text"), None);
        assert_eq!(parse_edit_value("true", "checkbox"), Some(json!(true)));
        assert_eq!(parse_edit_value("no", "checkbox"), Some(json!(false)));
        assert_eq!(parse_edit_value("42", "number"), Some(json!(42)));
        assert_eq!(parse_edit_value("12.75", "number"), Some(json!(12.75)));
        assert_eq!(
            parse_edit_value("#alpha, beta,  #gamma ", "tags"),
            Some(json!(["alpha", "beta", "gamma"]))
        );
        assert_eq!(
            parse_edit_value("2026-11-29", "date"),
            Some(json!("2026-11-29"))
        );
        assert_eq!(
            parse_edit_value("In Progress", "select"),
            Some(json!("In Progress"))
        );
    }

    #[test]
    fn test_optimistic_kanban_move_and_cell_update() {
        let r1 = sample_row("r-1", "Alpha", "Todo", 500);
        let r2 = sample_row("r-2", "Beta", "Done", 1200);
        let initial = KnowledgeBaseQueryResultWire {
            base_id: Some("b-1".into()),
            name: Some("Tasks".into()),
            view_type: "board".into(),
            spec: KnowledgeBaseSpecWire {
                view: Some("board".into()),
                group_by: Some("status".into()),
                board_columns: Some(vec!["Todo".into(), "Done".into()]),
                ..Default::default()
            },
            columns: vec![],
            discovered_properties: vec!["status".into()],
            rows: vec![r1.clone(), r2.clone()],
            groups: vec![
                KnowledgeBaseBoardGroupWire {
                    key: "Todo".into(),
                    label: "Todo".into(),
                    count: 1,
                    rows: vec![r1],
                },
                KnowledgeBaseBoardGroupWire {
                    key: "Done".into(),
                    label: "Done".into(),
                    count: 1,
                    rows: vec![r2],
                },
            ],
            total: 2,
            has_more: false,
        };

        let moved = move_card(&initial, "r-1", "Done", "status");
        assert_eq!(moved.groups[0].count, 0);
        assert!(moved.groups[0].rows.is_empty());
        assert_eq!(moved.groups[1].count, 2);
        assert_eq!(
            moved.groups[1]
                .rows
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec!["r-2", "r-1"]
        );
        assert_eq!(moved.rows[0].properties.get("status"), Some(&json!("Done")));

        let uncat = move_card(&moved, "r-1", "", "status");
        assert_eq!(uncat.rows[0].properties.get("status"), None);
        assert_eq!(uncat.groups.last().unwrap().key, "");
        assert_eq!(uncat.groups.last().unwrap().rows[0].id, "r-1");

        let unset = cell_update_for_move("r-1", "", "status");
        assert_eq!(unset.unset, Some(vec!["status".into()]));
        assert!(unset.set.is_none());

        let updated_tags =
            apply_cell_update(&initial, "r-1", "tags", Some(&json!(["urgent", "ship"])));
        assert_eq!(updated_tags.rows[0].tags, vec!["urgent", "ship"]);
    }

    #[test]
    fn test_filter_sort_options_and_target_pct() {
        let mut r1 = sample_row("r-1", "Alpha", "Todo", 1500);
        r1.computed.insert("target_pct".into(), json!(120.5));
        let r2 = sample_row("r-2", "Beta", "Done", 500);

        assert_eq!(target_percentage(&r1, "target_pct"), Some(100.0));
        assert_eq!(target_percentage(&r2, "target_pct"), None);

        let sorted = sort_rows(
            &[r2.clone(), r1.clone()],
            &KnowledgeBaseSortWire {
                field: "word_count".into(),
                dir: "desc".into(),
            },
            &[],
        );
        assert_eq!(sorted[0].id, "r-1");
        assert_eq!(sorted[1].id, "r-2");

        let filtered = filter_rows(&[r1.clone(), r2.clone()], "beta");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "r-2");

        let opts = select_options(
            "status",
            &[r1, r2],
            Some(&["Backlog".into(), "Todo".into()]),
        );
        assert_eq!(opts, vec!["Backlog", "Todo", "Done"]);
    }
}
