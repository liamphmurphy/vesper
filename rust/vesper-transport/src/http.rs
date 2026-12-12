//! Typed async HTTP client built over `vesper_client_api::{client, generated}`.

use std::time::Duration;

use reqwest::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use vesper_client_api::client::{
    ApiAuthMethod, ApiHttpClassification, api_auth_header, api_build_url, api_classify_http_error,
};
use vesper_client_api::generated::operations::{ApiOperationId, build_operation_path};
use vesper_client_store::profiles::CrEndpointCandidate;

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

    /// Probes candidate endpoints for `profile` in priority order (Bonjour LAN ->
    /// saved LAN -> primary URL -> Tailscale) and returns the first reachable client.
    pub async fn connect_with_failover(
        profile: &Profile,
        bonjour_lan_hosts: &[String],
        probe_timeout: Duration,
    ) -> Result<(Self, CrEndpointCandidate)> {
        profile.validate()?;
        let candidates = profile.candidate_endpoints(bonjour_lan_hosts);
        for candidate in candidates {
            let client = Self::new(candidate.url.clone(), profile.auth.to_api_auth())?;
            if client.probe_health(probe_timeout).await {
                return Ok((client, candidate));
            }
        }
        Err(TransportError::HttpStatus {
            status: 503,
            message: format!("no reachable endpoint for profile {}", profile.url),
        })
    }

    /// Executes an OpenAPI operation by [`ApiOperationId`] and decodes the JSON response.
    pub async fn call_operation<T: DeserializeOwned>(
        &self,
        op: ApiOperationId,
        path_params: &[(&str, &str)],
        query_params: &[(&str, &str)],
        body: Option<&impl Serialize>,
    ) -> Result<T> {
        let spec = op.spec();
        let path = build_operation_path(spec.path_template, path_params, query_params);
        let method = Method::from_bytes(spec.method.as_bytes()).unwrap_or(Method::GET);
        self.request_json(method, &path, body, &[]).await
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
