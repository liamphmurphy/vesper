//! Knowledge Bases and Sheets Data REST API services (Wave 4b).

use serde::{Deserialize, Serialize};

fn default_bar() -> String {
    "bar".to_string()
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
