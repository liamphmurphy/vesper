//! Knowledge Bases and Sheets Data REST API services (Wave 4b).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

fn default_eq() -> String {
    "eq".to_string()
}

fn default_title() -> String {
    "title".to_string()
}

fn default_asc() -> String {
    "asc".to_string()
}

fn default_text() -> String {
    "text".to_string()
}

fn default_table() -> String {
    "table".to_string()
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

fn default_true() -> bool {
    true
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseSort {
    #[serde(default = "default_title")]
    pub field: String,
    #[serde(default = "default_asc")]
    pub dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseColumn {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_text", rename = "type")]
    pub col_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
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
    pub sort: Option<Vec<ApiKnowledgeBaseSort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<ApiKnowledgeBaseColumn>>,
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
pub struct ApiKnowledgeBase {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default = "default_table")]
    pub view_type: String,
    #[serde(default)]
    pub spec: ApiKnowledgeBaseSpec,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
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
pub struct ApiKnowledgeBaseQueryResult {
    #[serde(default)]
    pub base_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_table")]
    pub view_type: String,
    #[serde(default)]
    pub spec: ApiKnowledgeBaseSpec,
    #[serde(default)]
    pub columns: Vec<ApiKnowledgeBaseColumn>,
    #[serde(default)]
    pub discovered_properties: Vec<String>,
    #[serde(default)]
    pub rows: Vec<ApiKnowledgeBaseRow>,
    #[serde(default)]
    pub groups: Vec<ApiKnowledgeBaseBoardGroup>,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseListResponse {
    #[serde(default)]
    pub bases: Vec<ApiKnowledgeBase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseDeleteResponse {
    #[serde(default = "default_true")]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_type: Option<String>,
    #[serde(default)]
    pub spec: ApiKnowledgeBaseSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBaseQueryBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ApiKnowledgeBaseSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBasePatchCellsBody {
    pub updates: Vec<ApiKnowledgeBaseCellUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnowledgeBasePatchCellsResponse {
    #[serde(default)]
    pub updated: Vec<ApiKnowledgeBaseRow>,
}

fn normalize_columns(columns: &mut [ApiKnowledgeBaseColumn]) {
    for col in columns {
        if col.label.is_empty() {
            col.label = col.key.clone();
        }
    }
}

fn normalize_spec(spec: &mut ApiKnowledgeBaseSpec) {
    if let Some(cols) = spec.columns.as_mut() {
        normalize_columns(cols);
    }
}

fn normalize_base(base: &mut ApiKnowledgeBase) {
    normalize_spec(&mut base.spec);
}

fn normalize_query_result(res: &mut ApiKnowledgeBaseQueryResult) {
    normalize_spec(&mut res.spec);
    normalize_columns(&mut res.columns);
    for group in &mut res.groups {
        if group.label.is_empty() {
            group.label = if group.key.is_empty() {
                "Uncategorized".to_string()
            } else {
                group.key.clone()
            };
        }
        if group.count == 0 && !group.rows.is_empty() {
            group.count = i64::try_from(group.rows.len()).unwrap_or(i64::MAX);
        }
    }
    if res.total == 0 && !res.rows.is_empty() {
        res.total = i64::try_from(res.rows.len()).unwrap_or(i64::MAX);
    }
}

// MARK: - Knowledge Bases REST Endpoints

/// `GET /api/v1/knowledge/bases`
#[uniffi::export]
pub async fn api_bases_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiKnowledgeBaseListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut res: ApiKnowledgeBaseListResponse = client
        .get_json("/api/v1/knowledge/bases", DEFAULT_TIMEOUT_SECS)
        .await?;
    for base in &mut res.bases {
        normalize_base(base);
    }
    Ok(res)
}

/// `GET /api/v1/knowledge/bases/{id}`
#[uniffi::export]
pub async fn api_bases_get(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnowledgeBase, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/bases/{}", percent_encode_component(&id));
    let mut base: ApiKnowledgeBase = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    normalize_base(&mut base);
    Ok(base)
}

/// `POST /api/v1/knowledge/bases`
#[uniffi::export]
pub async fn api_bases_create(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    input: ApiKnowledgeBaseInput,
) -> Result<ApiKnowledgeBase, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut base: ApiKnowledgeBase = client
        .send_json(
            "POST",
            "/api/v1/knowledge/bases",
            Some(&input),
            DEFAULT_TIMEOUT_SECS,
        )
        .await?;
    normalize_base(&mut base);
    Ok(base)
}

/// `PUT /api/v1/knowledge/bases/{id}`
#[uniffi::export]
pub async fn api_bases_update(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    input: ApiKnowledgeBaseInput,
) -> Result<ApiKnowledgeBase, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/bases/{}", percent_encode_component(&id));
    let mut base: ApiKnowledgeBase = client
        .send_json("PUT", &path, Some(&input), DEFAULT_TIMEOUT_SECS)
        .await?;
    normalize_base(&mut base);
    Ok(base)
}

/// `DELETE /api/v1/knowledge/bases/{id}`
#[uniffi::export]
pub async fn api_bases_delete(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnowledgeBaseDeleteResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/bases/{}", percent_encode_component(&id));
    client
        .send_json::<(), _>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/bases/query`
#[uniffi::export]
pub async fn api_bases_query(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiKnowledgeBaseQueryBody,
) -> Result<ApiKnowledgeBaseQueryResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut res: ApiKnowledgeBaseQueryResult = client
        .send_json(
            "POST",
            "/api/v1/knowledge/bases/query",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await?;
    normalize_query_result(&mut res);
    Ok(res)
}

/// `GET /api/v1/knowledge/bases/{id}/rows`
#[uniffi::export]
pub async fn api_bases_get_rows(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnowledgeBaseQueryResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/bases/{}/rows",
        percent_encode_component(&id)
    );
    let mut res: ApiKnowledgeBaseQueryResult = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    normalize_query_result(&mut res);
    Ok(res)
}

/// `PATCH /api/v1/knowledge/bases/cells`
#[uniffi::export]
pub async fn api_bases_update_cells(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    updates: Vec<ApiKnowledgeBaseCellUpdate>,
) -> Result<ApiKnowledgeBasePatchCellsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = ApiKnowledgeBasePatchCellsBody { updates };
    client
        .send_json(
            "PATCH",
            "/api/v1/knowledge/bases/cells",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSheetEvaluatedChart {
    pub chart: ApiSheetChartRecord,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub series: Vec<ApiSheetChartSeries>,
    #[serde(default)]
    pub waterfall: Vec<ApiSheetWaterfallStep>,
    #[serde(default)]
    pub slices: Vec<ApiSheetPieSlice>,
    #[serde(default)]
    pub total: f64,
}

// MARK: - Sheets Data REST Endpoints

/// `GET /api/v1/sheets/{id}/range[?sheet=...&range=...]`
#[uniffi::export]
pub async fn api_sheets_query_range(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workbook_id: String,
    sheet: Option<String>,
    range: Option<String>,
) -> Result<ApiSheetRangeResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut query_parts = Vec::new();
    if let Some(s) = sheet
        && !s.trim().is_empty()
    {
        query_parts.push(format!("sheet={}", percent_encode_component(&s)));
    }
    if let Some(r) = range
        && !r.trim().is_empty()
    {
        query_parts.push(format!("range={}", percent_encode_component(&r)));
    }
    let base = format!(
        "/api/v1/sheets/{}/range",
        percent_encode_component(&workbook_id)
    );
    let path = if query_parts.is_empty() {
        base
    } else {
        format!("{base}?{}", query_parts.join("&"))
    };
    let mut res: ApiSheetRangeResult = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    if res.row_count == 0 && !res.rows.is_empty() {
        res.row_count = i64::try_from(res.rows.len()).unwrap_or(i64::MAX);
    }
    if res.col_count == 0 && !res.headers.is_empty() {
        res.col_count = i64::try_from(res.headers.len()).unwrap_or(i64::MAX);
    }
    Ok(res)
}

/// `GET /api/v1/sheets/{id}/charts/{cid}/data`
#[uniffi::export]
pub async fn api_sheets_evaluate_chart(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    workbook_id: String,
    chart_id: String,
) -> Result<ApiSheetEvaluatedChart, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/sheets/{}/charts/{}/data",
        percent_encode_component(&workbook_id),
        percent_encode_component(&chart_id)
    );
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                },
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn block_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok".to_string(),
            }),
        }
    }

    #[test]
    fn bases_crud_endpoints_paths_methods_and_decode() {
        let fake_list = FakeTransport::new(
            200,
            br#"{"bases":[{"id":"b1","name":"Roadmap","spec":{"columns":[{"key":"status"}]}}]}"#,
        );
        let list = block_ready(api_bases_list(test_config(), fake_list.clone())).expect("list ok");
        assert_eq!(list.bases.len(), 1);
        assert_eq!(list.bases[0].id, "b1");
        assert_eq!(list.bases[0].view_type, "table");
        assert_eq!(
            list.bases[0].spec.columns.as_ref().expect("cols")[0].label,
            "status"
        );
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases"
        );
        assert_eq!(fake_list.captured().method, "GET");

        let fake_get =
            FakeTransport::new(200, br#"{"id":"b/1","name":"My Base","view_type":"board"}"#);
        let base = block_ready(api_bases_get(
            test_config(),
            fake_get.clone(),
            "b/1".to_string(),
        ))
        .expect("get ok");
        assert_eq!(base.view_type, "board");
        assert_eq!(
            fake_get.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/b%2F1"
        );

        let fake_create = FakeTransport::new(201, br#"{"id":"b2","name":"New Base"}"#);
        let input = ApiKnowledgeBaseInput {
            name: "New Base".to_string(),
            description: Some("Desc".to_string()),
            folder: None,
            view_type: Some("gallery".to_string()),
            spec: ApiKnowledgeBaseSpec {
                filters: Some(vec![ApiKnowledgeBaseFilter {
                    field: "status".to_string(),
                    op: "eq".to_string(),
                    value_json: Some(r#""active""#.to_string()),
                }]),
                ..Default::default()
            },
        };
        let created = block_ready(api_bases_create(
            test_config(),
            fake_create.clone(),
            input.clone(),
        ))
        .expect("create ok");
        assert_eq!(created.id, "b2");
        let req = fake_create.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/knowledge/bases");
        let body_val: serde_json::Value =
            serde_json::from_slice(&req.body.expect("body")).expect("json");
        assert_eq!(body_val["name"], "New Base");
        assert_eq!(body_val["view_type"], "gallery");
        assert_eq!(body_val["spec"]["filters"][0]["value"], "active");

        let fake_update = FakeTransport::new(200, br#"{"id":"b2","name":"Updated"}"#);
        let updated = block_ready(api_bases_update(
            test_config(),
            fake_update.clone(),
            "b2".to_string(),
            input,
        ))
        .expect("update ok");
        assert_eq!(updated.name, "Updated");
        assert_eq!(fake_update.captured().method, "PUT");
        assert_eq!(
            fake_update.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/b2"
        );

        let fake_delete = FakeTransport::new(200, br#"{"deleted":true}"#);
        let del = block_ready(api_bases_delete(
            test_config(),
            fake_delete.clone(),
            "b2".to_string(),
        ))
        .expect("delete ok");
        assert!(del.deleted);
        assert_eq!(fake_delete.captured().method, "DELETE");
        assert_eq!(
            fake_delete.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/b2"
        );
    }

    #[test]
    fn bases_query_rows_and_patch_cells() {
        let query_json = br#"{
            "base_id":"b1",
            "view_type":"board",
            "columns":[{"key":"priority"}],
            "rows":[{"id":"p1","title":"Doc 1","properties":{"priority":1,"done":true},"computed":{"target_pct":75}}],
            "groups":[{"key":"","rows":[{"id":"p1","title":"Doc 1"}]}]
        }"#;
        let fake_query = FakeTransport::new(200, query_json);
        let res = block_ready(api_bases_query(
            test_config(),
            fake_query.clone(),
            ApiKnowledgeBaseQueryBody {
                spec: Some(ApiKnowledgeBaseSpec {
                    folder: Some("notes".to_string()),
                    limit: Some(50),
                    ..Default::default()
                }),
                raw: None,
            },
        ))
        .expect("query ok");
        assert_eq!(res.total, 1);
        assert_eq!(res.columns[0].label, "priority");
        assert_eq!(res.groups[0].label, "Uncategorized");
        assert_eq!(res.groups[0].count, 1);
        assert_eq!(res.rows[0].audience, "private");
        assert_eq!(res.rows[0].kind, "document");
        let props: serde_json::Value =
            serde_json::from_str(&res.rows[0].properties_json).expect("props json");
        assert_eq!(props["priority"], 1);
        assert_eq!(props["done"], true);
        let req = fake_query.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/query"
        );

        let fake_rows = FakeTransport::new(200, query_json);
        let rows_res = block_ready(api_bases_get_rows(
            test_config(),
            fake_rows.clone(),
            "base 1".to_string(),
        ))
        .expect("rows ok");
        assert_eq!(rows_res.rows.len(), 1);
        assert_eq!(
            fake_rows.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/base%201/rows"
        );

        let fake_patch = FakeTransport::new(200, br#"{"updated":[{"id":"p1","title":"Doc 1"}]}"#);
        let patch = block_ready(api_bases_update_cells(
            test_config(),
            fake_patch.clone(),
            vec![ApiKnowledgeBaseCellUpdate {
                page_id: "p1".to_string(),
                set_json: Some(r#"{"status":"done"}"#.to_string()),
                unset: Some(vec!["owner".to_string()]),
            }],
        ))
        .expect("patch ok");
        assert_eq!(patch.updated.len(), 1);
        let patch_req = fake_patch.captured();
        assert_eq!(patch_req.method, "PATCH");
        assert_eq!(
            patch_req.url,
            "http://127.0.0.1:8080/api/v1/knowledge/bases/cells"
        );
        let patch_body: serde_json::Value =
            serde_json::from_slice(&patch_req.body.expect("body")).expect("json");
        assert_eq!(patch_body["updates"][0]["page_id"], "p1");
        assert_eq!(patch_body["updates"][0]["set"]["status"], "done");
        assert_eq!(patch_body["updates"][0]["unset"][0], "owner");
    }

    #[test]
    fn sheets_query_range_encodes_query_and_decodes_cells() {
        let range_json = br#"{
            "workbook_id":"wb1",
            "workbook_title":"Budget",
            "sheet_name":"Q1 Summary",
            "range":"A1:B2",
            "headers":["Item","Amount"],
            "rows":[
                [
                    {"ref":"A1","raw":"Rent","value":"Rent","display":"Rent"},
                    {"ref":"B1","raw":"=100+20","value":120,"display":"$120.00","format":{"kind":"currency","currency":"USD","bold":true}}
                ]
            ]
        }"#;
        let fake = FakeTransport::new(200, range_json);
        let res = block_ready(api_sheets_query_range(
            test_config(),
            fake.clone(),
            "wb/1".to_string(),
            Some("Q1 Summary".to_string()),
            Some("A1:B2".to_string()),
        ))
        .expect("range ok");
        assert_eq!(res.row_count, 1);
        assert_eq!(res.col_count, 2);
        assert_eq!(res.rows[0][1].cell_ref, "B1");
        assert_eq!(res.rows[0][1].value_json.as_deref(), Some("120"));
        assert!(res.rows[0][1].format.as_ref().expect("fmt").bold);
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/sheets/wb%2F1/range?sheet=Q1%20Summary&range=A1%3AB2"
        );

        // Blank/whitespace query params are omitted.
        let fake_empty = FakeTransport::new(200, br#"{"workbook_id":"wb1"}"#);
        let _ = block_ready(api_sheets_query_range(
            test_config(),
            fake_empty.clone(),
            "wb1".to_string(),
            Some("   ".to_string()),
            None,
        ))
        .expect("empty query ok");
        assert_eq!(
            fake_empty.captured().url,
            "http://127.0.0.1:8080/api/v1/sheets/wb1/range"
        );
    }

    #[test]
    fn sheets_evaluate_chart_decodes_series_and_options() {
        let chart_json = br#"{
            "chart":{
                "id":"c1",
                "workbook_id":"wb1",
                "title":"Revenue",
                "chart_type":"stacked_bar",
                "range_a1":"A1:C5",
                "value_cols":["B","C"],
                "options":{"legend":true}
            },
            "categories":["Jan","Feb"],
            "series":[{"name":"Sales","values":[10.5,20.0],"color_hint":"blue"}],
            "waterfall":[{"label":"Start","delta":10.5,"start":0.0,"end":10.5,"is_total":false}],
            "slices":[{"label":"A","value":10.5,"percent":50.0,"color_hint":"green"}],
            "total":30.5
        }"#;
        let fake = FakeTransport::new(200, chart_json);
        let res = block_ready(api_sheets_evaluate_chart(
            test_config(),
            fake.clone(),
            "wb1".to_string(),
            "c/1".to_string(),
        ))
        .expect("chart ok");
        assert_eq!(res.chart.id, "c1");
        assert_eq!(res.chart.chart_type, "stacked_bar");
        assert_eq!(
            res.chart.options_json.as_deref(),
            Some(r#"{"legend":true}"#)
        );
        assert_eq!(res.series.len(), 1);
        assert_eq!(res.waterfall.len(), 1);
        assert_eq!(res.slices.len(), 1);
        assert_eq!(res.total, 30.5);
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/sheets/wb1/charts/c%2F1/data"
        );
    }
}
