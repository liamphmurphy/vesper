//! Foreign async HTTP byte transport seam (`ApiHttpTransport`) shared by Apple
//! (`URLSession` + `CompanionTLSPinning`) and Rust (`vesper-transport`) shells.
//!
//! Keeps `vesper-client` free of C-compiled TLS crates (`aws-lc-sys`/`ring`) for
//! fast Linux-to-Apple cross-compilation while letting Rust own 100% of request
//! construction, auth headers, error classification, and `serde` JSON decoding.

use std::fmt;
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::client::{
    ApiAuthMethod, ApiHeaderPair, ApiHttpClassification, api_auth_header, api_build_url,
    api_classify_http_error,
};

/// Wire HTTP request built by Rust and executed by the host platform's byte transport.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ApiHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<ApiHeaderPair>,
    pub body: Option<Vec<u8>>,
    pub timeout_secs: f64,
}

/// Raw HTTP response returned by the host platform's byte transport.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiHttpResponse {
    pub status_code: u16,
    pub body: Vec<u8>,
}

/// Typed error returned by Rust API domain services over UniFFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ApiTransportError {
    Unauthorized,
    Http { status: u16, message: String },
    Timeout,
    Unreachable { message: String },
    InvalidPath { path: String },
    Encoding { message: String },
    Decoding { message: String },
}

impl fmt::Display for ApiTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized => write!(f, "Vesper isn't signed in."),
            Self::Http { message, .. } => write!(f, "{message}"),
            Self::Timeout => write!(f, "Vesper didn't answer in time."),
            Self::Unreachable { message } if !message.is_empty() => write!(f, "{message}"),
            Self::Unreachable { .. } => write!(f, "Vesper isn't reachable."),
            Self::InvalidPath { path } => write!(f, "refusing non-API path {path}"),
            Self::Encoding { message } => write!(f, "encoding error: {message}"),
            Self::Decoding { message } => write!(f, "decoding error: {message}"),
        }
    }
}

impl std::error::Error for ApiTransportError {}

/// Foreign async HTTP byte transport implemented by Swift (`URLSession` +
/// `CompanionTLSPinning`) on Apple platforms and `vesper-transport` on Rust shells.
#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait ApiHttpTransport: Send + Sync {
    async fn execute(&self, request: ApiHttpRequest) -> Result<ApiHttpResponse, ApiTransportError>;
}

/// Session configuration for executing typed Rust API requests over [`ApiHttpTransport`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiSessionConfig {
    pub base_url: String,
    pub auth: Option<ApiAuthMethod>,
}

/// Rust-side typed JSON client over a foreign [`ApiHttpTransport`].
pub struct ApiTransportClient {
    base_url: String,
    auth: Option<ApiAuthMethod>,
    transport: Arc<dyn ApiHttpTransport>,
}

impl ApiTransportClient {
    pub fn new(
        base_url: String,
        auth: Option<ApiAuthMethod>,
        transport: Arc<dyn ApiHttpTransport>,
    ) -> Self {
        Self {
            base_url,
            auth,
            transport,
        }
    }

    pub fn from_config(config: ApiSessionConfig, transport: Arc<dyn ApiHttpTransport>) -> Self {
        Self::new(config.base_url, config.auth, transport)
    }

    pub async fn request_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        timeout_secs: f64,
    ) -> Result<Vec<u8>, ApiTransportError> {
        self.request_raw_with_headers(method, path, &[], body, timeout_secs)
            .await
    }

    pub async fn request_raw_with_headers(
        &self,
        method: &str,
        path: &str,
        extra_headers: &[ApiHeaderPair],
        body: Option<Vec<u8>>,
        timeout_secs: f64,
    ) -> Result<Vec<u8>, ApiTransportError> {
        let url = api_build_url(self.base_url.clone(), path.to_string()).map_err(|_| {
            ApiTransportError::InvalidPath {
                path: path.to_string(),
            }
        })?;
        let mut headers = vec![ApiHeaderPair {
            name: "Accept".to_string(),
            value: "application/json".to_string(),
        }];
        if body.is_some() {
            headers.push(ApiHeaderPair {
                name: "Content-Type".to_string(),
                value: "application/json".to_string(),
            });
        }
        if let Some(auth) = &self.auth {
            headers.push(api_auth_header(auth.clone()));
        }
        headers.extend_from_slice(extra_headers);
        let response = self
            .transport
            .execute(ApiHttpRequest {
                method: method.to_string(),
                url,
                headers,
                body,
                timeout_secs,
            })
            .await?;

        match api_classify_http_error(i32::from(response.status_code), response.body.clone()) {
            ApiHttpClassification::Success => Ok(response.body),
            ApiHttpClassification::Unauthorized { .. } => Err(ApiTransportError::Unauthorized),
            ApiHttpClassification::HttpError { status, message } => Err(ApiTransportError::Http {
                status: u16::try_from(status).unwrap_or(response.status_code),
                message,
            }),
        }
    }

    pub async fn get_json<Res: DeserializeOwned>(
        &self,
        path: &str,
        timeout_secs: f64,
    ) -> Result<Res, ApiTransportError> {
        let bytes = self.request_raw("GET", path, None, timeout_secs).await?;
        serde_json::from_slice(&bytes).map_err(|e| ApiTransportError::Decoding {
            message: e.to_string(),
        })
    }

    pub async fn send_json<Req: Serialize, Res: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&Req>,
        timeout_secs: f64,
    ) -> Result<Res, ApiTransportError> {
        let raw_body = match body {
            Some(b) => Some(
                serde_json::to_vec(b).map_err(|e| ApiTransportError::Encoding {
                    message: e.to_string(),
                })?,
            ),
            None => None,
        };
        let bytes = self
            .request_raw(method, path, raw_body, timeout_secs)
            .await?;
        serde_json::from_slice(&bytes).map_err(|e| ApiTransportError::Decoding {
            message: e.to_string(),
        })
    }

    pub async fn send_empty<Req: Serialize>(
        &self,
        method: &str,
        path: &str,
        body: Option<&Req>,
        timeout_secs: f64,
    ) -> Result<(), ApiTransportError> {
        let raw_body = match body {
            Some(b) => Some(
                serde_json::to_vec(b).map_err(|e| ApiTransportError::Encoding {
                    message: e.to_string(),
                })?,
            ),
            None => None,
        };
        let _ = self
            .request_raw(method, path, raw_body, timeout_secs)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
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

    #[test]
    fn transport_client_builds_auth_headers_and_decodes_json() {
        let fake = Arc::new(FakeTransport {
            last_request: Mutex::new(None),
            response: ApiHttpResponse {
                status_code: 200,
                body: br#"{"ok":true}"#.to_vec(),
            },
        });
        let client = ApiTransportClient::new(
            "http://127.0.0.1:8080".to_string(),
            Some(ApiAuthMethod::Bearer {
                token: "tok-123".to_string(),
            }),
            fake.clone(),
        );
        let fut = client.get_json::<serde_json::Value>("/api/v1/health", 15.0);
        // Poll once (FakeTransport is immediately ready).
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        let res = match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(r) => r,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        };
        assert_eq!(res.expect("ok")["ok"], true);
        let req = fake
            .last_request
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("captured request");
        assert_eq!(req.method, "GET");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/health");
        assert!(
            req.headers
                .iter()
                .any(|h| { h.name == "Authorization" && h.value == "Bearer tok-123" })
        );
    }
}
