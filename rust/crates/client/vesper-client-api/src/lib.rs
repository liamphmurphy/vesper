//! Step 3 API & Companion core:
//! - Build-time OpenAPI schema & operation codegen (`generated`)
//! - Core URL validation, auth header, and HTTP error classification (`client`)
//! - Companion SHA-256 leaf certificate TLS pinning (`tls_pin`)
//! - Companion LAN / Bonjour / Tailscale endpoint failover ordering (`endpoint`)
//!
//! Every UniFFI-exported symbol is prefixed `Api*` / `api_*` to avoid collisions with
//! VesperCore's Swift types.

pub mod client;
pub mod endpoint;
pub mod generated;
pub mod services;
pub mod tls_pin;
pub mod transport;

pub use client::{
    ApiAuthMethod, ApiClientError, ApiHeaderPair, ApiHttpClassification, api_auth_header,
    api_build_url, api_classify_http_error, api_error_message,
};
pub use endpoint::{ApiCompanionEndpoint, ApiCompanionTransport, api_companion_candidates};
pub use generated::{ApiOpenApiSummary, api_openapi_summary};
pub use tls_pin::{api_sha256_fingerprint_hex, api_tls_pin_matches};
pub use transport::{
    ApiHttpRequest, ApiHttpResponse, ApiHttpTransport, ApiSessionConfig, ApiTransportClient,
    ApiTransportError,
};

uniffi::setup_scaffolding!();
