//! Typed async HTTP client built over `vesper_client_api::{client, generated}`.

use std::time::Duration;

use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use vesper_client_api::client::{
    ApiAuthMethod, ApiHttpClassification, api_auth_header, api_build_url, api_classify_http_error,
};

use crate::config::Profile;
use crate::error::{Result, TransportError};

/// Async HTTP client for Vesper's REST API.
#[derive(Debug, Clone)]
pub struct VesperHttpClient {
    base_url: String,
    auth: Option<ApiAuthMethod>,
    client: reqwest::Client,
}

impl VesperHttpClient {
    pub fn from_profile(profile: &Profile) -> Result<Self> {
        profile.validate()?;
        let client = reqwest::Client::builder()
            .user_agent("vesper-transport/0.1")
            .build()?;
        Ok(Self {
            base_url: profile.url.clone(),
            auth: profile.auth.to_api_auth(),
            client,
        })
    }

    pub fn new(base_url: impl Into<String>, auth: Option<ApiAuthMethod>) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("vesper-transport/0.1")
            .build()?;
        Ok(Self {
            base_url: base_url.into(),
            auth,
            client,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn auth(&self) -> Option<&ApiAuthMethod> {
        self.auth.as_ref()
    }

    pub fn raw_client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Probes `GET /api/v1/health` with `timeout` and returns true on any 2xx response.
    pub async fn probe_health(&self, timeout: Duration) -> bool {
        let Ok(url) = api_build_url(self.base_url.clone(), "/api/v1/health".to_string()) else {
            return false;
        };
        let mut req = self.client.get(url).timeout(timeout);
        if let Some(auth) = &self.auth {
            let hdr = api_auth_header(auth.clone());
            req = req.header(&hdr.name, &hdr.value);
        }
        matches!(req.send().await, Ok(resp) if resp.status().is_success())
    }

    /// Sends a JSON request to an `/api/v1/...` path and decodes the JSON response.
    pub async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        api_path: &str,
        body: Option<&impl Serialize>,
        extra_headers: &[(&str, &str)],
    ) -> Result<T> {
        let bytes = self
            .request_bytes(method, api_path, body, extra_headers)
            .await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Sends a request to an `/api/v1/...` path and returns the raw response bytes.
    pub async fn request_bytes(
        &self,
        method: Method,
        api_path: &str,
        body: Option<&impl Serialize>,
        extra_headers: &[(&str, &str)],
    ) -> Result<Vec<u8>> {
        let url = api_build_url(self.base_url.clone(), api_path.to_string())?;
        let mut req = self.client.request(method, url);
        if let Some(auth) = &self.auth {
            let hdr = api_auth_header(auth.clone());
            req = req.header(&hdr.name, &hdr.value);
        }
        for (k, v) in extra_headers {
            req = req.header(*k, *v);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16() as i32;
        let bytes = resp.bytes().await?.to_vec();
        match api_classify_http_error(status, bytes.clone()) {
            ApiHttpClassification::Success => Ok(bytes),
            ApiHttpClassification::Unauthorized { message } => {
                Err(TransportError::Unauthorized { message })
            }
            ApiHttpClassification::HttpError { status, message } => {
                Err(TransportError::HttpStatus { status, message })
            }
        }
    }
}
