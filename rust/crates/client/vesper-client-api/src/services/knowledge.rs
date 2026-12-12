//! Knowledge Wiki REST API services (Wave 4b).

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::client::{
    ApiHeaderPair, ApiHttpClassification, api_auth_header, api_build_url, api_classify_http_error,
};
use crate::transport::{
    ApiHttpRequest, ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError,
};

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

fn default_private() -> String {
    "private".to_string()
}

fn default_document() -> String {
    "document".to_string()
}

fn default_unresolved() -> String {
    "unresolved".to_string()
}

fn default_user() -> String {
    "user".to_string()
}

fn default_attachments_folder() -> String {
    "attachments".to_string()
}

fn default_octet_stream() -> String {
    "application/octet-stream".to_string()
}

fn default_empty_object() -> String {
    "{}".to_string()
}

fn default_level() -> i64 {
    1
}

fn default_true() -> bool {
    true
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

// MARK: - Pages, Embeds, Reviews & Versions DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPageRow {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default)]
    pub summary: String,
    #[serde(
        default = "default_empty_object",
        rename = "properties",
        with = "json_object_string"
    )]
    pub properties_json: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub unresolved: i64,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default = "default_document")]
    pub kind: String,
    #[serde(default)]
    pub canvas_id: Option<String>,
    #[serde(default)]
    pub sheet_workbook_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPageTable {
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub rows: Vec<ApiKnPageRow>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct ApiKnListPagesQuery {
    pub q: Option<String>,
    pub tag: Option<String>,
    pub folder: Option<String>,
    pub audience: Option<String>,
    pub include_agent: bool,
    pub orphans: bool,
    pub unresolved: bool,
    pub kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPageQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(
        default,
        rename = "properties",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub properties_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphans: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_agent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPageInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_md: Option<String>,
    #[serde(
        default,
        rename = "properties",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub properties_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnEmbed {
    #[serde(rename = "ref")]
    pub ref_val: String,
    #[serde(default = "default_unresolved")]
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub markdown: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub available: bool,
    #[serde(
        default,
        rename = "data",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub data_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiKnPageChange {
    pub raw_json: String,
}

impl Serialize for ApiKnPageChange {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        json_object_string::serialize(&self.raw_json, serializer)
    }
}

impl<'de> Deserialize<'de> for ApiKnPageChange {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw_json = json_object_string::deserialize(deserializer)?;
        Ok(Self { raw_json })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnReview {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub review_state: Option<String>,
    #[serde(default)]
    pub changes: Vec<ApiKnPageChange>,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPendingReview {
    pub id: String,
    pub page_id: String,
    #[serde(default)]
    pub page_title: String,
    #[serde(default)]
    pub page_path: String,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub review_state: Option<String>,
    #[serde(default)]
    pub changes: Vec<ApiKnPageChange>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPendingReviewsResponse {
    #[serde(default)]
    pub reviews: Vec<ApiKnPendingReview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnReviewDecision {
    pub index: i64,
    pub accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnVersion {
    pub id: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "default_user")]
    pub author_type: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default = "default_document")]
    pub kind: String,
    #[serde(default)]
    pub canvas_id: Option<String>,
    #[serde(default)]
    pub sheet_workbook_id: Option<String>,
    #[serde(default)]
    pub body_md: Option<String>,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default)]
    pub version_id: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(
        default = "default_empty_object",
        rename = "properties",
        with = "json_object_string"
    )]
    pub properties_json: String,
    #[serde(default)]
    pub direct: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub embeds: Vec<ApiKnEmbed>,
    #[serde(default)]
    pub reviews: Vec<ApiKnReview>,
    #[serde(default)]
    pub versions: Vec<ApiKnVersion>,
}

// MARK: - Network Graph DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnNetworkNode {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default = "default_private")]
    pub audience: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnNetworkLink {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub unresolved: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnNetwork {
    #[serde(default)]
    pub nodes: Vec<ApiKnNetworkNode>,
    #[serde(default)]
    pub links: Vec<ApiKnNetworkLink>,
}

// MARK: - Attachments, Assets, Headings, Folders & Templates DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAttachmentUsage {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAttachment {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, rename = "ref")]
    pub ref_val: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_octet_stream")]
    pub content_type: String,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub usage_count: i64,
    #[serde(default)]
    pub used_in: Vec<ApiKnAttachmentUsage>,
    #[serde(default = "default_true")]
    pub is_owner: bool,
}

impl ApiKnAttachment {
    fn normalize(mut self) -> Self {
        if self.title.is_empty() {
            self.title = self.filename.clone();
        }
        if self.path.is_empty() {
            self.path = format!("attachments/{}", self.filename);
        }
        if self.usage_count == 0 && !self.used_in.is_empty() {
            self.usage_count = i64::try_from(self.used_in.len()).unwrap_or(0);
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAttachmentsResponse {
    #[serde(default = "default_attachments_folder")]
    pub folder: String,
    #[serde(default)]
    pub attachments: Vec<ApiKnAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAttachmentDeleteResponse {
    #[serde(default)]
    pub deleted: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAssetSuggestion {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "ref")]
    pub ref_val: String,
    #[serde(default)]
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnAssetsResponse {
    #[serde(default)]
    pub images: Vec<ApiKnAssetSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnUploadedAsset {
    pub id: String,
    #[serde(default, rename = "ref")]
    pub ref_val: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnHeadingRow {
    pub page_id: String,
    #[serde(default)]
    pub page_title: String,
    #[serde(default)]
    pub page_path: String,
    #[serde(default = "default_private")]
    pub audience: String,
    #[serde(default = "default_level")]
    pub level: i64,
    #[serde(default)]
    pub anchor: String,
    #[serde(default)]
    pub heading: String,
    #[serde(default)]
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnHeadingsResponse {
    #[serde(default)]
    pub headings: Vec<ApiKnHeadingRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnDeleteResponse {
    #[serde(default)]
    pub deleted: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnMoveFolderResponse {
    #[serde(default)]
    pub moved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnTemplatesResponse {
    #[serde(default)]
    pub templates: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnLegacyResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub url: String,
}

// MARK: - Vault Imports DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnVaultEntry {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub renamed: Option<bool>,
    #[serde(default)]
    pub conflict: Option<bool>,
    #[serde(default)]
    pub duplicate: Option<bool>,
    #[serde(default)]
    pub original_title: Option<String>,
    #[serde(default)]
    pub existing_id: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub daily: Option<bool>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub unsupported: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnVaultPlan {
    #[serde(default)]
    pub entries: Vec<ApiKnVaultEntry>,
    #[serde(default)]
    pub notes: i64,
    #[serde(default)]
    pub attachments: i64,
    #[serde(default)]
    pub resolved: i64,
    #[serde(default)]
    pub unresolved: Vec<String>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnImportResult {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnImportJob {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub plan: Option<ApiKnVaultPlan>,
    #[serde(default)]
    pub report: Option<Vec<ApiKnImportResult>>,
    #[serde(default)]
    pub files_done: i64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiKnImportsListResponse {
    #[serde(default)]
    pub imports: Vec<ApiKnImportJob>,
}

// MARK: - Internal Wire Request Bodies & Helpers

#[derive(Serialize)]
struct DailyNoteBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    template: Option<String>,
}

#[derive(Serialize)]
struct PageControlsBody {
    direct: bool,
    paused: bool,
}

#[derive(Serialize)]
struct AttachChatBody {
    chat_id: String,
}

#[derive(Serialize)]
struct ResolveReviewBody {
    decisions: Vec<ApiKnReviewDecision>,
}

#[derive(Serialize)]
struct FileCaptureBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    merge: Option<String>,
}

#[derive(Serialize)]
struct FromCanvasBody {
    chat_id: String,
    canvas_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

#[derive(Serialize)]
struct MoveFolderBody {
    from: String,
    to: String,
    agent: bool,
}

#[derive(Serialize)]
struct DeleteFolderBody {
    folder: String,
    agent: bool,
}

#[derive(Serialize)]
struct RenameAttachmentBody {
    filename: String,
}

#[derive(Serialize)]
struct ConfirmImportBody {
    policy: String,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

fn normalize_page_query(query: ApiKnPageQuery) -> ApiKnPageQuery {
    let properties_json = query.properties_json.filter(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && trimmed != "{}"
    });
    ApiKnPageQuery {
        text: non_empty(query.text),
        folder: non_empty(query.folder),
        tag: non_empty(query.tag),
        audience: non_empty(query.audience),
        properties_json,
        after: non_empty(query.after),
        before: non_empty(query.before),
        links_to: non_empty(query.links_to),
        orphans: (query.orphans == Some(true)).then_some(true),
        unresolved: (query.unresolved == Some(true)).then_some(true),
        include_agent: (query.include_agent == Some(true)).then_some(true),
        kind: non_empty(query.kind),
        limit: query.limit,
        offset: query.offset.filter(|&o| o > 0),
    }
}

fn append_query_param(params: &mut Vec<String>, key: &str, value: &str) {
    params.push(format!("{key}={}", percent_encode_component(value)));
}

fn with_query(base: &str, params: &[String]) -> String {
    if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", params.join("&"))
    }
}

fn build_list_pages_path(query: &ApiKnListPagesQuery) -> String {
    let mut params = Vec::new();
    if let Some(q) = query.q.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "q", q);
    }
    if let Some(tag) = query.tag.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "tag", tag);
    }
    if let Some(folder) = query.folder.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "folder", folder);
    }
    if let Some(audience) = query.audience.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "audience", audience);
    }
    if query.include_agent {
        append_query_param(&mut params, "include_agent", "true");
    }
    if query.orphans {
        append_query_param(&mut params, "orphans", "true");
    }
    if query.unresolved {
        append_query_param(&mut params, "unresolved", "true");
    }
    if let Some(kind) = query.kind.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "kind", kind);
    }
    if let Some(limit) = query.limit {
        params.push(format!("limit={limit}"));
    }
    if let Some(offset) = query.offset
        && offset > 0
    {
        params.push(format!("offset={offset}"));
    }
    with_query("/api/v1/knowledge/pages", &params)
}

async fn post_raw_bytes_json<Res: de::DeserializeOwned>(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    path: &str,
    content_type: &str,
    body: Vec<u8>,
    timeout_secs: f64,
) -> Result<Res, ApiTransportError> {
    let url = api_build_url(config.base_url, path.to_string()).map_err(|_| {
        ApiTransportError::InvalidPath {
            path: path.to_string(),
        }
    })?;
    let mut headers = vec![
        ApiHeaderPair {
            name: "Accept".to_string(),
            value: "application/json".to_string(),
        },
        ApiHeaderPair {
            name: "Content-Type".to_string(),
            value: content_type.to_string(),
        },
    ];
    if let Some(auth) = config.auth {
        headers.push(api_auth_header(auth));
    }
    let response = transport
        .execute(ApiHttpRequest {
            method: "POST".to_string(),
            url,
            headers,
            body: Some(body),
            timeout_secs,
        })
        .await?;

    match api_classify_http_error(i32::from(response.status_code), response.body.clone()) {
        ApiHttpClassification::Success => {
            serde_json::from_slice(&response.body).map_err(|e| ApiTransportError::Decoding {
                message: e.to_string(),
            })
        }
        ApiHttpClassification::Unauthorized { .. } => Err(ApiTransportError::Unauthorized),
        ApiHttpClassification::HttpError { status, message } => Err(ApiTransportError::Http {
            status: u16::try_from(status).unwrap_or(response.status_code),
            message,
        }),
    }
}

// MARK: - Pages Endpoints

/// `GET /api/v1/knowledge/pages`
#[uniffi::export]
pub async fn api_kn_list_pages(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    query: ApiKnListPagesQuery,
) -> Result<ApiKnPageTable, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = build_list_pages_path(&query);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/knowledge/query`
#[uniffi::export]
pub async fn api_kn_query_pages(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiKnPageQuery,
) -> Result<ApiKnPageTable, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let normalized = normalize_page_query(body);
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/query",
            Some(&normalized),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// Fetches every explorer page across 200-row pages (matching web `useAllPages`).
#[uniffi::export]
pub async fn api_kn_fetch_all_pages(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    include_agent: bool,
) -> Result<Vec<ApiKnPageRow>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut out = Vec::new();
    let mut offset: i64 = 0;
    while offset <= 20_000 {
        let query = ApiKnListPagesQuery {
            audience: include_agent.then(|| "agent".to_string()),
            include_agent,
            limit: Some(200),
            offset: Some(offset),
            ..ApiKnListPagesQuery::default()
        };
        let path = build_list_pages_path(&query);
        let table: ApiKnPageTable = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
        let is_empty = table.rows.is_empty();
        let has_more = table.has_more;
        out.extend(table.rows);
        if !has_more || is_empty {
            break;
        }
        offset += 200;
    }
    Ok(out)
}

/// `GET /api/v1/knowledge/pages/{id}`
#[uniffi::export]
pub async fn api_kn_get_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/pages/{}", percent_encode_component(&id));
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/knowledge/pages`
#[uniffi::export]
pub async fn api_kn_create_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiKnPageInput,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/pages",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PUT /api/v1/knowledge/pages/{id}`
#[uniffi::export]
pub async fn api_kn_save_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiKnPageInput,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/pages/{}", percent_encode_component(&id));
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/knowledge/pages/{id}` (move / rename page)
#[uniffi::export]
pub async fn api_kn_move_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    title: Option<String>,
    path: String,
) -> Result<ApiKnPage, ApiTransportError> {
    let body = ApiKnPageInput {
        title,
        path: Some(path),
        ..ApiKnPageInput::default()
    };
    api_kn_save_page(config, transport, id, body).await
}

/// `DELETE /api/v1/knowledge/pages/{id}`
#[uniffi::export]
pub async fn api_kn_delete_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnDeleteResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/knowledge/pages/{}", percent_encode_component(&id));
    client
        .send_json::<(), _>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/capture`
#[uniffi::export]
pub async fn api_kn_capture_note(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiKnPageInput,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/capture",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/knowledge/daily`
#[uniffi::export]
pub async fn api_kn_daily_note(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    date: Option<String>,
    folder: Option<String>,
    template: Option<String>,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = DailyNoteBody {
        date,
        folder,
        template,
    };
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/daily",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PUT /api/v1/knowledge/pages/{id}/controls`
#[uniffi::export]
pub async fn api_kn_update_page_controls(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    direct: bool,
    paused: bool,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/controls",
        percent_encode_component(&id)
    );
    let body = PageControlsBody { direct, paused };
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `PUT /api/v1/knowledge/pages/{id}/chat`
#[uniffi::export]
pub async fn api_kn_attach_chat(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    chat_id: String,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/chat",
        percent_encode_component(&id)
    );
    let body = AttachChatBody { chat_id };
    client
        .send_json("PUT", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

// MARK: - Reviews & Versions Endpoints

/// `GET /api/v1/knowledge/reviews`
#[uniffi::export]
pub async fn api_kn_list_pending_reviews(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiKnPendingReviewsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/knowledge/reviews", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/pages/{id}/reviews/{version}/resolve`
#[uniffi::export]
pub async fn api_kn_resolve_review(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    version_id: String,
    decisions: Vec<ApiKnReviewDecision>,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/reviews/{}/resolve",
        percent_encode_component(&id),
        percent_encode_component(&version_id)
    );
    let body = ResolveReviewBody { decisions };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/pages/{id}/restore/{version}`
#[uniffi::export]
pub async fn api_kn_restore_version(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    version_id: String,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/restore/{}",
        percent_encode_component(&id),
        percent_encode_component(&version_id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/pages/{id}/file`
#[uniffi::export]
pub async fn api_kn_file_capture(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    folder: Option<String>,
    merge: Option<String>,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/file",
        percent_encode_component(&id)
    );
    let body = FileCaptureBody { folder, merge };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/pages/from-canvas`
#[uniffi::export]
pub async fn api_kn_move_canvas_to_page(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: String,
    canvas_id: String,
    folder: Option<String>,
) -> Result<ApiKnPage, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = FromCanvasBody {
        chat_id,
        canvas_id,
        folder,
    };
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/pages/from-canvas",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// MARK: - Folders Endpoints

/// `POST /api/v1/knowledge/folders/move`
#[uniffi::export]
pub async fn api_kn_move_folder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    from: String,
    to: String,
    agent: bool,
) -> Result<ApiKnMoveFolderResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = MoveFolderBody { from, to, agent };
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/folders/move",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/knowledge/folders/delete`
#[uniffi::export]
pub async fn api_kn_delete_folder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    folder: String,
    agent: bool,
) -> Result<ApiKnDeleteResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = DeleteFolderBody { folder, agent };
    client
        .send_json(
            "POST",
            "/api/v1/knowledge/folders/delete",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

// MARK: - Saved Query, Graph, Templates, Headings & Assets Endpoints

/// `GET /api/v1/knowledge/pages/{id}/query`
#[uniffi::export]
pub async fn api_kn_get_saved_query(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnPageTable, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/pages/{}/query",
        percent_encode_component(&id)
    );
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/knowledge/network[?include_agent=true]`
#[uniffi::export]
pub async fn api_kn_get_network(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    include_agent: bool,
) -> Result<ApiKnNetwork, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = if include_agent {
        "/api/v1/knowledge/network?include_agent=true"
    } else {
        "/api/v1/knowledge/network"
    };
    client.get_json(path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/knowledge/templates`
#[uniffi::export]
pub async fn api_kn_get_templates(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiKnTemplatesResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/knowledge/templates", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/knowledge/assets[?q=...]`
#[uniffi::export]
pub async fn api_kn_list_assets(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    q: Option<String>,
) -> Result<ApiKnAssetsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(q) = q.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "q", q);
    }
    let path = with_query("/api/v1/knowledge/assets", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/knowledge/attachments[?q=...]`
#[uniffi::export]
pub async fn api_kn_list_attachments(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    q: Option<String>,
) -> Result<ApiKnAttachmentsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(q) = q.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "q", q);
    }
    let path = with_query("/api/v1/knowledge/attachments", &params);
    let mut resp: ApiKnAttachmentsResponse = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    resp.attachments = resp
        .attachments
        .into_iter()
        .map(ApiKnAttachment::normalize)
        .collect();
    Ok(resp)
}

/// `PATCH /api/v1/knowledge/attachments/{id}`
#[uniffi::export]
pub async fn api_kn_rename_attachment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    filename: String,
) -> Result<ApiKnAttachment, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/attachments/{}",
        percent_encode_component(&id)
    );
    let body = RenameAttachmentBody { filename };
    let attachment: ApiKnAttachment = client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await?;
    Ok(attachment.normalize())
}

/// `DELETE /api/v1/knowledge/attachments/{id}`
#[uniffi::export]
pub async fn api_kn_delete_attachment(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnAttachmentDeleteResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/attachments/{}",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/knowledge/headings[?q=...&include_agent=true]`
#[uniffi::export]
pub async fn api_kn_list_headings(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    q: Option<String>,
    include_agent: bool,
) -> Result<ApiKnHeadingsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(q) = q.as_deref().filter(|s| !s.is_empty()) {
        append_query_param(&mut params, "q", q);
    }
    if include_agent {
        append_query_param(&mut params, "include_agent", "true");
    }
    let path = with_query("/api/v1/knowledge/headings", &params);
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/knowledge/assets[?filename=...]` (raw binary upload)
#[uniffi::export]
pub async fn api_kn_upload_asset(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    data: Vec<u8>,
    filename: String,
) -> Result<ApiKnUploadedAsset, ApiTransportError> {
    let mut params = Vec::new();
    if !filename.is_empty() {
        append_query_param(&mut params, "filename", &filename);
    }
    let path = with_query("/api/v1/knowledge/assets", &params);
    post_raw_bytes_json(
        config,
        transport,
        &path,
        "application/octet-stream",
        data,
        DEFAULT_TIMEOUT_SECS,
    )
    .await
}

/// `GET /api/v1/knowledge/legacy?path=...`
#[uniffi::export]
pub async fn api_kn_resolve_legacy(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    path: String,
) -> Result<ApiKnLegacyResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    append_query_param(&mut params, "path", &path);
    let url_path = with_query("/api/v1/knowledge/legacy", &params);
    client.get_json(&url_path, DEFAULT_TIMEOUT_SECS).await
}

// MARK: - Vault Imports Endpoints

/// `GET /api/v1/knowledge/imports`
#[uniffi::export]
pub async fn api_kn_list_imports(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiKnImportsListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/knowledge/imports", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/knowledge/imports/{id}`
#[uniffi::export]
pub async fn api_kn_get_import(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnImportJob, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/imports/{}",
        percent_encode_component(&id)
    );
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/knowledge/imports[?folder=...]` (raw zip upload)
#[uniffi::export]
pub async fn api_kn_upload_vault(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    zip_data: Vec<u8>,
    folder: String,
) -> Result<ApiKnImportJob, ApiTransportError> {
    let mut params = Vec::new();
    if !folder.is_empty() {
        append_query_param(&mut params, "folder", &folder);
    }
    let path = with_query("/api/v1/knowledge/imports", &params);
    post_raw_bytes_json(
        config,
        transport,
        &path,
        "application/zip",
        zip_data,
        DEFAULT_TIMEOUT_SECS,
    )
    .await
}

/// `POST /api/v1/knowledge/imports/{id}/confirm`
#[uniffi::export]
pub async fn api_kn_confirm_import(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    policy: String,
) -> Result<ApiKnImportJob, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/imports/{}/confirm",
        percent_encode_component(&id)
    );
    let body = ConfirmImportBody { policy };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/imports/{id}/cancel`
#[uniffi::export]
pub async fn api_kn_cancel_import(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnImportJob, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/imports/{}/cancel",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/knowledge/imports/{id}/undo`
#[uniffi::export]
pub async fn api_kn_undo_import(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiKnImportJob, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/knowledge/imports/{}/undo",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::ApiHttpResponse;
    use std::collections::VecDeque;
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        requests: Mutex<Vec<ApiHttpRequest>>,
        responses: Mutex<VecDeque<ApiHttpResponse>>,
    }

    impl FakeTransport {
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Self::sequence(vec![ApiHttpResponse {
                status_code,
                body: body.to_vec(),
            }])
        }

        fn sequence(responses: Vec<ApiHttpResponse>) -> Arc<Self> {
            Arc::new(Self {
                requests: Mutex::new(Vec::new()),
                responses: Mutex::new(responses.into()),
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last()
                .cloned()
                .expect("captured request")
        }

        fn captured_all(&self) -> Vec<ApiHttpRequest> {
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(request);
            let next = self
                .responses
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or(ApiHttpResponse {
                    status_code: 500,
                    body: b"no queued response".to_vec(),
                });
            Ok(next)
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
    fn pages_crud_and_pagination() {
        let fake_list = FakeTransport::new(
            200,
            br#"{"columns":["title"],"rows":[{"id":"p1","title":"Alpha","path":"Notes/Alpha","properties":{"status":"active"}}],"has_more":false}"#,
        );
        let table = block_ready(api_kn_list_pages(
            test_config(),
            fake_list.clone(),
            ApiKnListPagesQuery {
                q: Some("alpha beta".to_string()),
                folder: Some("Notes".to_string()),
                include_agent: true,
                limit: Some(50),
                offset: Some(0),
                ..ApiKnListPagesQuery::default()
            },
        ))
        .expect("list ok");
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.rows[0].audience, "private");
        assert_eq!(table.rows[0].kind, "document");
        assert!(table.rows[0].properties_json.contains("active"));
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages?q=alpha%20beta&folder=Notes&include_agent=true&limit=50"
        );

        let fake_all = FakeTransport::sequence(vec![
            ApiHttpResponse {
                status_code: 200,
                body: br#"{"rows":[{"id":"p1","title":"One"}],"has_more":true}"#.to_vec(),
            },
            ApiHttpResponse {
                status_code: 200,
                body: br#"{"rows":[{"id":"p2","title":"Two"}],"has_more":false}"#.to_vec(),
            },
        ]);
        let all = block_ready(api_kn_fetch_all_pages(
            test_config(),
            fake_all.clone(),
            true,
        ))
        .expect("fetch all ok");
        assert_eq!(all.len(), 2);
        let reqs = fake_all.captured_all();
        assert_eq!(reqs.len(), 2);
        assert_eq!(
            reqs[0].url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages?audience=agent&include_agent=true&limit=200"
        );
        assert_eq!(
            reqs[1].url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages?audience=agent&include_agent=true&limit=200&offset=200"
        );

        let fake_get = FakeTransport::new(
            200,
            br#"{"id":"p/1","title":"Doc","body_md":"hello","properties":{"tag":"x"},"embeds":[{"ref":"![[a.png]]","available":true}]}"#,
        );
        let page = block_ready(api_kn_get_page(
            test_config(),
            fake_get.clone(),
            "p/1".to_string(),
        ))
        .expect("get ok");
        assert_eq!(page.id, "p/1");
        assert_eq!(page.embeds.len(), 1);
        assert_eq!(page.embeds[0].kind, "unresolved");
        assert_eq!(
            fake_get.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages/p%2F1"
        );

        let fake_create = FakeTransport::new(200, br#"{"id":"p2","title":"New"}"#);
        let created = block_ready(api_kn_create_page(
            test_config(),
            fake_create.clone(),
            ApiKnPageInput {
                title: Some("New".to_string()),
                properties_json: Some(r#"{"priority":1}"#.to_string()),
                ..ApiKnPageInput::default()
            },
        ))
        .expect("create ok");
        assert_eq!(created.id, "p2");
        let req = fake_create.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/knowledge/pages");
        assert_eq!(
            String::from_utf8(req.body.expect("body")).expect("utf8"),
            r#"{"title":"New","properties":{"priority":1}}"#
        );

        let fake_move = FakeTransport::new(200, br#"{"id":"p2","title":"Renamed","path":"A/B"}"#);
        let moved = block_ready(api_kn_move_page(
            test_config(),
            fake_move.clone(),
            "p2".to_string(),
            Some("Renamed".to_string()),
            "A/B".to_string(),
        ))
        .expect("move ok");
        assert_eq!(moved.path.as_deref(), Some("A/B"));
        assert_eq!(fake_move.captured().method, "PUT");

        let fake_delete = FakeTransport::new(200, br#"{"deleted":["p2"]}"#);
        let deleted = block_ready(api_kn_delete_page(
            test_config(),
            fake_delete.clone(),
            "p2".to_string(),
        ))
        .expect("delete ok");
        assert_eq!(deleted.deleted, vec!["p2"]);
        assert_eq!(fake_delete.captured().method, "DELETE");
    }

    #[test]
    fn query_pages_omits_empty_and_false_fields() {
        let fake = FakeTransport::new(200, br#"{"columns":[],"rows":[],"has_more":false}"#);
        let _ = block_ready(api_kn_query_pages(
            test_config(),
            fake.clone(),
            ApiKnPageQuery {
                text: Some(String::new()),
                folder: Some("Projects".to_string()),
                properties_json: Some(r#"{"status":"open"}"#.to_string()),
                orphans: Some(false),
                unresolved: Some(true),
                offset: Some(0),
                limit: Some(25),
                ..ApiKnPageQuery::default()
            },
        ))
        .expect("query ok");
        let req = fake.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/knowledge/query");
        let body_str = String::from_utf8(req.body.expect("body")).expect("utf8");
        let parsed: serde_json::Value = serde_json::from_str(&body_str).expect("valid json");
        assert_eq!(parsed["folder"], "Projects");
        assert_eq!(parsed["properties"]["status"], "open");
        assert_eq!(parsed["unresolved"], true);
        assert_eq!(parsed["limit"], 25);
        assert!(parsed.get("text").is_none());
        assert!(parsed.get("orphans").is_none());
        assert!(parsed.get("offset").is_none());
    }

    #[test]
    fn folders_versions_and_reviews() {
        let fake_move = FakeTransport::new(200, br#"{"moved":["a","b"]}"#);
        let moved = block_ready(api_kn_move_folder(
            test_config(),
            fake_move.clone(),
            "Old".to_string(),
            "New".to_string(),
            false,
        ))
        .expect("move folder ok");
        assert_eq!(moved.moved, vec!["a", "b"]);
        assert_eq!(
            fake_move.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/folders/move"
        );

        let fake_del = FakeTransport::new(200, br#"{"deleted":["a"]}"#);
        let deleted = block_ready(api_kn_delete_folder(
            test_config(),
            fake_del.clone(),
            "Old".to_string(),
            true,
        ))
        .expect("delete folder ok");
        assert_eq!(deleted.deleted, vec!["a"]);
        assert_eq!(
            fake_del.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/folders/delete"
        );

        let fake_reviews = FakeTransport::new(
            200,
            br#"{"reviews":[{"id":"v2","page_id":"p1","page_title":"Doc","changes":[{"kind":"replace","index":0,"state":"pending"}]}]}"#,
        );
        let reviews = block_ready(api_kn_list_pending_reviews(
            test_config(),
            fake_reviews.clone(),
        ))
        .expect("reviews ok");
        assert_eq!(reviews.reviews.len(), 1);
        assert!(reviews.reviews[0].changes[0].raw_json.contains("replace"));

        let fake_resolve = FakeTransport::new(200, br#"{"id":"p1","title":"Doc"}"#);
        let _ = block_ready(api_kn_resolve_review(
            test_config(),
            fake_resolve.clone(),
            "p1".to_string(),
            "v2".to_string(),
            vec![ApiKnReviewDecision {
                index: 0,
                accept: true,
                reason: Some("looks good".to_string()),
            }],
        ))
        .expect("resolve ok");
        assert_eq!(
            fake_resolve.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages/p1/reviews/v2/resolve"
        );

        let fake_restore = FakeTransport::new(
            200,
            br#"{"id":"p1","versions":[{"id":"v1","seq":1,"label":"init"}]}"#,
        );
        let restored = block_ready(api_kn_restore_version(
            test_config(),
            fake_restore.clone(),
            "p1".to_string(),
            "v1".to_string(),
        ))
        .expect("restore ok");
        assert_eq!(restored.versions.len(), 1);
        assert_eq!(restored.versions[0].author_type, "user");
        assert_eq!(
            fake_restore.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/pages/p1/restore/v1"
        );
    }

    #[test]
    fn graph_attachments_and_vault_imports() {
        let fake_net = FakeTransport::new(
            200,
            br#"{"nodes":[{"id":"p1","title":"A","path":"A"}],"links":[{"source":"p1","target":"p2"}]}"#,
        );
        let net = block_ready(api_kn_get_network(test_config(), fake_net.clone(), true))
            .expect("network ok");
        assert_eq!(net.nodes.len(), 1);
        assert_eq!(net.links.len(), 1);
        assert_eq!(
            fake_net.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/network?include_agent=true"
        );

        let fake_att = FakeTransport::new(
            200,
            br#"{"attachments":[{"id":"a1","filename":"pic.png","used_in":[{"id":"p1","title":"Doc"}]}]}"#,
        );
        let att_resp = block_ready(api_kn_list_attachments(
            test_config(),
            fake_att.clone(),
            Some("pic".to_string()),
        ))
        .expect("attachments ok");
        assert_eq!(att_resp.folder, "attachments");
        assert_eq!(att_resp.attachments[0].title, "pic.png");
        assert_eq!(att_resp.attachments[0].path, "attachments/pic.png");
        assert_eq!(att_resp.attachments[0].usage_count, 1);

        let fake_upload = FakeTransport::new(
            200,
            br#"{"id":"u1","ref":"assets/img.png","url":"/assets/u1"}"#,
        );
        let uploaded = block_ready(api_kn_upload_asset(
            test_config(),
            fake_upload.clone(),
            vec![1, 2, 3],
            "img.png".to_string(),
        ))
        .expect("upload asset ok");
        assert_eq!(uploaded.id, "u1");
        let upload_req = fake_upload.captured();
        assert_eq!(
            upload_req.url,
            "http://127.0.0.1:8080/api/v1/knowledge/assets?filename=img.png"
        );
        assert!(
            upload_req
                .headers
                .iter()
                .any(|h| { h.name == "Content-Type" && h.value == "application/octet-stream" })
        );

        let fake_vault = FakeTransport::new(
            200,
            br#"{"id":"imp1","state":"planned","folder":"Vault","plan":{"notes":3,"attachments":1}}"#,
        );
        let job = block_ready(api_kn_upload_vault(
            test_config(),
            fake_vault.clone(),
            vec![0x50, 0x4B, 0x03, 0x04],
            "Vault".to_string(),
        ))
        .expect("upload vault ok");
        assert_eq!(job.id, "imp1");
        assert_eq!(job.plan.as_ref().map(|p| p.notes), Some(3));
        let vault_req = fake_vault.captured();
        assert_eq!(
            vault_req.url,
            "http://127.0.0.1:8080/api/v1/knowledge/imports?folder=Vault"
        );
        assert!(
            vault_req
                .headers
                .iter()
                .any(|h| h.name == "Content-Type" && h.value == "application/zip")
        );

        let fake_confirm = FakeTransport::new(200, br#"{"id":"imp1","state":"running"}"#);
        let confirmed = block_ready(api_kn_confirm_import(
            test_config(),
            fake_confirm.clone(),
            "imp1".to_string(),
            "keep_both".to_string(),
        ))
        .expect("confirm ok");
        assert_eq!(confirmed.state, "running");
        assert_eq!(
            fake_confirm.captured().url,
            "http://127.0.0.1:8080/api/v1/knowledge/imports/imp1/confirm"
        );
    }
}
