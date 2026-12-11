//! Host macOS build backend trait behind `mac.vesper.internal`.
//!
//! Keeps `/usr/local/bin/mac` and every harness unchanged while running
//! trusted repositories inside a network-disabled host `sandbox-exec` Seatbelt
//! sandbox ([`super::mac_sandbox::HostSandboxMac`]).

use std::sync::Arc;

use axum::Router;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use vesper_guest_proto::{
    MAC_PATH_AGENT_LOG, MAC_PATH_EXEC, MAC_PATH_PLAN, MAC_PATH_PULL, MAC_PATH_START,
    MAC_PATH_UPLOAD, MacStatus,
};

use super::mac_sandbox::HostSandboxMac;
use crate::microvm::driver::BoxFuture;

/// Set to `1` in a run's processes when `mac` can reach the host macOS build
/// sandbox, so personas (and their instructions) know it's available.
pub const MACOS_ENV: &str = "VESPER_MACOS";

/// Configured macOS build mode (`RUNNER_MACOS_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacOsMode {
    Sandbox,
    Off,
}

impl MacOsMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            _ => Self::Sandbox,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::Off => "off",
        }
    }
}

/// Host backend serving the 6 `MAC_PATH_*` endpoints at `mac.vesper.internal`.
pub trait MacBackend: Send + Sync {
    /// Returns an [`axum::Router`] serving `mac.vesper.internal` for `run_id`.
    ///
    /// `repo_key` scopes persistent per-repo build caches (e.g. SwiftPM /
    /// Clang module caches). `allow_host_sandbox` controls whether host
    /// `sandbox-exec` may run build scripts for this repository; untrusted
    /// repositories (`false`) are refused.
    fn handler(&self, run_id: &str, repo_key: Option<&str>, allow_host_sandbox: bool) -> Router;

    /// Stops any active macOS sandbox execution for `run_id`.
    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()>;

    /// Stops `run_id` and removes its per-run staging directory.
    fn remove_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()>;

    /// Stops all active macOS sandbox executions without preventing future starts.
    fn stop_all<'a>(&'a self) -> BoxFuture<'a, ()>;

    /// Permanently shuts down the backend.
    fn close<'a>(&'a self) -> BoxFuture<'a, ()>;

    /// Human-readable backend mode (`"sandbox"` or `"off"`).
    fn mode_name(&self) -> &'static str;
}

/// Dispatches `mac.vesper.internal` requests to [`HostSandboxMac`] for trusted
/// repositories and returns clear refusal errors when disabled, unavailable, or
/// blocked by per-repository trust policy.
pub struct MacBackendRouter {
    mode: MacOsMode,
    sandbox: Option<Arc<HostSandboxMac>>,
}

impl MacBackendRouter {
    pub fn new(mode: MacOsMode, sandbox: Option<Arc<HostSandboxMac>>) -> Arc<Self> {
        Arc::new(Self { mode, sandbox })
    }
}

impl MacBackend for MacBackendRouter {
    fn handler(&self, run_id: &str, repo_key: Option<&str>, allow_host_sandbox: bool) -> Router {
        match self.mode {
            MacOsMode::Off => {
                refused_router("mac: macOS builds are disabled (RUNNER_MACOS_MODE=off)")
            }
            MacOsMode::Sandbox => {
                if !allow_host_sandbox {
                    return refused_router(
                        "mac: host sandbox-exec is disabled for this repository (allow_host_mac_sandbox=false)",
                    );
                }
                match &self.sandbox {
                    Some(sb) => sb.handler(run_id, repo_key),
                    None => refused_router("mac: host sandbox-exec is unavailable on this host"),
                }
            }
        }
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.stop(run_id).await;
            }
        })
    }

    fn remove_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.remove_run(run_id).await;
            }
        })
    }

    fn stop_all<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.stop_all().await;
            }
        })
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.close().await;
            }
        })
    }

    fn mode_name(&self) -> &'static str {
        if self.mode == MacOsMode::Sandbox && self.sandbox.is_some() {
            "sandbox"
        } else {
            "off"
        }
    }
}

/// Returns a router answering all 6 `MAC_PATH_*` endpoints with a clear error
/// (NDJSON `status: "error"` on `/v1/start` so `vesper-mac` prints the exact
/// reason, and `403 Forbidden` plain text on all other endpoints).
pub(crate) fn refused_router(message: &str) -> Router {
    let msg_start = message.to_owned();
    let msg_other = message.to_owned();
    let err_handler = move || {
        let m = msg_other.clone();
        async move {
            (
                http::StatusCode::FORBIDDEN,
                [(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                format!("{m}\n"),
            )
                .into_response()
        }
    };
    let start_handler = move || {
        let m = msg_start.clone();
        async move {
            let mut line = serde_json::to_vec(&MacStatus {
                status: "error".into(),
                message: m,
            })
            .unwrap_or_default();
            line.push(b'\n');
            let mut resp: Response = line.into_response();
            resp.headers_mut().insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("application/x-ndjson"),
            );
            resp
        }
    };
    Router::new()
        .route(MAC_PATH_START, post(start_handler))
        .route(MAC_PATH_PLAN, post(err_handler.clone()))
        .route(MAC_PATH_UPLOAD, post(err_handler.clone()))
        .route(MAC_PATH_EXEC, post(err_handler.clone()))
        .route(MAC_PATH_PULL, post(err_handler.clone()))
        .route(MAC_PATH_AGENT_LOG, post(err_handler))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use http::{Method, Request, StatusCode};
    use tower::ServiceExt as _;

    use super::*;
    use crate::engine::mac_sandbox::HostSandboxMacConfig;

    #[test]
    fn mac_os_mode_parses_sandbox_and_off() {
        assert_eq!(MacOsMode::parse("sandbox"), MacOsMode::Sandbox);
        assert_eq!(MacOsMode::parse("  SANDBOX "), MacOsMode::Sandbox);
        assert_eq!(MacOsMode::parse("off"), MacOsMode::Off);
        assert_eq!(MacOsMode::parse("OFF"), MacOsMode::Off);
        assert_eq!(MacOsMode::Sandbox.as_str(), "sandbox");
        assert_eq!(MacOsMode::Off.as_str(), "off");
    }

    #[tokio::test]
    async fn router_reports_mode_and_refuses_off_unavailable_and_untrusted() {
        let off = MacBackendRouter::new(MacOsMode::Off, None);
        assert_eq!(off.mode_name(), "off");
        let resp = off
            .handler("run-1", None, true)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_START)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body =
            String::from_utf8_lossy(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .into_owned();
        assert!(body.contains("RUNNER_MACOS_MODE=off"), "{body}");

        let unavailable = MacBackendRouter::new(MacOsMode::Sandbox, None);
        assert_eq!(unavailable.mode_name(), "off");
        let resp = unavailable
            .handler("run-1", None, true)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let body =
            String::from_utf8_lossy(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .into_owned();
        assert!(body.contains("unavailable on this host"), "{body}");

        let tmp = tempfile::tempdir().unwrap();
        let sb = HostSandboxMac::new(HostSandboxMacConfig {
            state_dir: tmp.path().to_path_buf(),
            use_seatbelt: false,
            ..HostSandboxMacConfig::default()
        });
        let active = MacBackendRouter::new(MacOsMode::Sandbox, Some(sb));
        assert_eq!(active.mode_name(), "sandbox");
        let resp = active
            .handler("run-1", Some("github.com/untrusted/repo"), false)
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let body =
            String::from_utf8_lossy(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .into_owned();
        assert!(body.contains("allow_host_mac_sandbox=false"), "{body}");
        assert!(!body.contains("VM fallback"), "{body}");
    }
}
