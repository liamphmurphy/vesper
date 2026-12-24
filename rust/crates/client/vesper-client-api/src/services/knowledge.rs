//! Knowledge Wiki REST API services (Wave 4b).

use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

fn default_private() -> String {
    "private".to_string()
}

fn default_document() -> String {
    "document".to_string()
}

fn default_octet_stream() -> String {
    "application/octet-stream".to_string()
}

fn default_empty_object() -> String {
    "{}".to_string()
}

fn default_true() -> bool {
    true
}

/// Serializes/deserializes an optional JSON-encoded string directly as its raw JSON value on the wire.
mod opt_json_string {}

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

// MARK: - Network Graph DTOs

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

impl ApiKnAttachment {}

// MARK: - Vault Imports DTOs

// MARK: - Internal Wire Request Bodies & Helpers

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

// MARK: - Pages Endpoints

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

// MARK: - Reviews & Versions Endpoints

// MARK: - Folders Endpoints

// MARK: - Saved Query, Graph, Templates, Headings & Assets Endpoints

// MARK: - Vault Imports Endpoints

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::collections::VecDeque;
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        requests: Mutex<Vec<ApiHttpRequest>>,
        responses: Mutex<VecDeque<ApiHttpResponse>>,
    }

    impl FakeTransport {
        fn sequence(responses: Vec<ApiHttpResponse>) -> Arc<Self> {
            Arc::new(Self {
                requests: Mutex::new(Vec::new()),
                responses: Mutex::new(responses.into()),
            })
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
    fn fetch_all_pages_follows_pagination() {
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
    }
}
