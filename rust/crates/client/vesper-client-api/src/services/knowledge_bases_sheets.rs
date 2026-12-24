//! Knowledge Bases and Sheets Data REST API services (Wave 4b).

use serde::{Deserialize, Serialize};

use crate::generated::domain_schemas::{KnowledgeBaseColumn, KnowledgeBaseSort};

fn default_eq() -> String {
    "eq".to_string()
}

fn default_private() -> String {
    "private".to_string()
}

fn default_document() -> String {
    "document".to_string()
}

fn default_bar() -> String {
    "bar".to_string()
}

fn default_empty_object() -> String {
    "{}".to_string()
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Serializes/deserializes an optional JSON-encoded string directly as its raw JSON value on the wire.
mod opt_json_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
    use serde_json::Value;

    pub fn serialize<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(raw) => {
                let parsed: Value = serde_json::from_str(raw).map_err(serde::ser::Error::custom)?;
                parsed.serialize(serializer)
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<Value>::deserialize(deserializer)?;
        match opt {
            None | Some(Value::Null) => Ok(None),
            Some(v) => serde_json::to_string(&v)
                .map(Some)
                .map_err(de::Error::custom),
        }
    }
}

/// Serializes/deserializes a JSON-encoded object string directly as a JSON value on the wire,
/// defaulting to `"{}"` when `null` or empty.
mod json_object_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
    use serde_json::{Map, Value};

    pub fn serialize<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let trimmed = value.trim();
        let parsed = if trimmed.is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str(trimmed).map_err(serde::ser::Error::custom)?
        };
        parsed.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<Value>::deserialize(deserializer)?;
        match opt {
            None | Some(Value::Null) => Ok("{}".to_string()),
            Some(v) => serde_json::to_string(&v).map_err(de::Error::custom),
        }
    }
}

// MARK: - Knowledge Bases DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseFilter {
    #[serde(default)]
    pub field: String,
    #[serde(default = "default_eq")]
    pub op: String,
    #[serde(
        default,
        rename = "value",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub value_json: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseSpec {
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
    pub filters: Option<Vec<ApiKnowledgeBaseFilter>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<Vec<KnowledgeBaseSort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<KnowledgeBaseColumn>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseRow {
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
    #[serde(
        default = "default_empty_object",
        rename = "properties",
        with = "json_object_string"
    )]
    pub properties_json: String,
    #[serde(
        default = "default_empty_object",
        rename = "computed",
        with = "json_object_string"
    )]
    pub computed_json: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub unresolved: i64,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseBoardGroup {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub rows: Vec<ApiKnowledgeBaseRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseCellUpdate {
    pub page_id: String,
    #[serde(
        default,
        rename = "set",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub set_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unset: Option<Vec<String>>,
}

// MARK: - Knowledge Bases REST Endpoints

// MARK: - Sheets Data DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetCellFormat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetRangeCell {
    #[serde(default, rename = "ref")]
    pub cell_ref: String,
    #[serde(default)]
    pub raw: String,
    #[serde(
        default,
        rename = "value",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub value_json: Option<String>,
    #[serde(default)]
    pub display: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub format: Option<ApiSheetCellFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetRangeResult {
    #[serde(default)]
    pub workbook_id: String,
    #[serde(default)]
    pub workbook_title: String,
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub range: String,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<ApiSheetRangeCell>>,
    #[serde(default)]
    pub row_count: i64,
    #[serde(default)]
    pub col_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetChartSeries {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub values: Vec<f64>,
    #[serde(default)]
    pub color_hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetWaterfallStep {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub delta: f64,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub is_total: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetPieSlice {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub value: f64,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub color_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetChartRecord {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub workbook_id: String,
    #[serde(default)]
    pub sheet_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_bar")]
    pub chart_type: String,
    #[serde(default)]
    pub range_a1: String,
    #[serde(default)]
    pub category_col: String,
    #[serde(default)]
    pub value_cols: Vec<String>,
    #[serde(
        default,
        rename = "options",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub options_json: Option<String>,
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}
