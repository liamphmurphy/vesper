//! Shared async HTTP, SSE, and authentication transport for Rust Vesper shells
//! (`vesper-tui`, future Linux GUI, headless CLI).
//!
//! Built on top of the pure-sync [`vesper_client`] core so OpenAPI URL construction,
//! auth headers, HTTP error classification, SSE framing, and reconnect backoff are
//! never duplicated.

pub mod auth;
pub mod config;
pub mod error;
pub mod http;
pub mod sse;
pub mod ws;

pub use auth::{
    CliAuthPollResponse, CliAuthStartResponse, CliAuthStatus, CompanionPairResponse,
    browser_link_login, companion_pair,
};
pub use config::{AuthConfig, Profile, TransportConfig};
pub use error::{Result, TransportError};
pub use http::VesperHttpClient;
pub use reqwest::Method;
pub use sse::{SseConfig, SseEvent, SseHandle, spawn_sse_stream};
pub use ws::{
    LocalRunnerWsClient, build_local_runner_ws_url, connect_local_runner, http_to_ws_url,
};
