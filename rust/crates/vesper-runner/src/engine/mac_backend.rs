//! Unified macOS build backend trait behind `mac.vesper.internal`.
//!
//! Keeps `/usr/local/bin/mac` and every harness unchanged while letting Vesper
//! run trusted repos inside a network-disabled host `sandbox-exec` Seatbelt
//! sandbox ([`super::mac_sandbox::HostSandboxMac`]) and optionally fall back
//! to a macOS Virtualization.framework guest VM ([`super::microvm_macos::MacOsGuests`]).

use std::sync::Arc;

use axum::Router;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use vesper_guest_proto::{
    MAC_PATH_AGENT_LOG, MAC_PATH_EXEC, MAC_PATH_PLAN, MAC_PATH_PULL, MAC_PATH_START,
    MAC_PATH_UPLOAD, MacStatus,
};

use super::mac_sandbox::HostSandboxMac;
use super::microvm_macos::MacOsGuests;
use crate::microvm::driver::BoxFuture;

/// Configured macOS execution mode (`RUNNER_MACOS_MODE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacOsMode {
    Sandbox,
    Vm,
    Auto,
    Off,
}

impl MacOsMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sandbox" => Self::Sandbox,
            "vm" => Self::Vm,
            "off" => Self::Off,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::Vm => "vm",
            Self::Auto => "auto",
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
    /// repositories (`false`) must fall back to VM mode or be refused.
    fn handler(&self, run_id: &str, repo_key: Option<&str>, allow_host_sandbox: bool) -> Router;

    /// Stops any active macOS execution/VM for `run_id`.
    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()>;

    /// Stops `run_id` and removes its per-run staging or VM disk directory.
    fn remove_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()>;

    /// Stops all active macOS executions/VMs without preventing future starts.
    fn stop_all<'a>(&'a self) -> BoxFuture<'a, ()>;

    /// Permanently shuts down the backend.
    fn close<'a>(&'a self) -> BoxFuture<'a, ()>;

    /// Human-readable backend mode (`"sandbox"`, `"vm"`, or `"hybrid"`).
    fn mode_name(&self) -> &'static str;
}

/// Wrapper implementing [`MacBackend`] for an `Arc<MacOsGuests>` so it can be
/// passed directly as `Arc<dyn MacBackend>`.
pub struct MacVmBackend(pub Arc<MacOsGuests>);

impl MacBackend for MacVmBackend {
    fn handler(&self, run_id: &str, _repo_key: Option<&str>, _allow_host_sandbox: bool) -> Router {
        self.0.handler(run_id)
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(self.0.stop(run_id))
    }

    fn remove_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0.stop(run_id).await;
            self.0.remove_run_dir(run_id);
        })
    }

    fn stop_all<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(self.0.stop_all())
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(self.0.close())
    }

    fn mode_name(&self) -> &'static str {
        "vm"
    }
}

/// Dispatches `mac.vesper.internal` requests between [`HostSandboxMac`] (for
/// trusted repos) and an optional [`MacOsGuests`] VM fallback (for untrusted
/// repos or explicit `RUNNER_MACOS_MODE=vm`).
pub struct MacBackendRouter {
    mode: MacOsMode,
    sandbox: Option<Arc<HostSandboxMac>>,
    vm: Option<Arc<MacOsGuests>>,
}

impl MacBackendRouter {
    pub fn new(
        mode: MacOsMode,
        sandbox: Option<Arc<HostSandboxMac>>,
        vm: Option<Arc<MacOsGuests>>,
    ) -> Arc<Self> {
        Arc::new(Self { mode, sandbox, vm })
    }
}

impl MacBackend for MacBackendRouter {
    fn handler(&self, run_id: &str, repo_key: Option<&str>, allow_host_sandbox: bool) -> Router {
        match self.mode {
            MacOsMode::Off => {
                refused_router("mac: macOS builds are disabled (RUNNER_MACOS_MODE=off)")
            }
            MacOsMode::Vm => match &self.vm {
                Some(vm) => vm.handler(run_id),
                None => refused_router(
                    "mac: RUNNER_MACOS_MODE=vm is configured, but no macOS golden image is available",
                ),
            },
            MacOsMode::Sandbox | MacOsMode::Auto => {
                if allow_host_sandbox && let Some(sb) = &self.sandbox {
                    return sb.handler(run_id, repo_key);
                }
                if let Some(vm) = &self.vm {
                    return vm.handler(run_id);
                }
                if !allow_host_sandbox {
                    refused_router(
                        "mac: host sandbox-exec is disabled for this repository (allow_host_mac_sandbox=false) and no macOS VM fallback is configured",
                    )
                } else {
                    refused_router(
                        "mac: host sandbox-exec is unavailable on this host and no macOS VM fallback is configured",
                    )
                }
            }
        }
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.stop(run_id).await;
            }
            if let Some(vm) = &self.vm {
                vm.stop(run_id).await;
            }
        })
    }

    fn remove_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.remove_run(run_id).await;
            }
            if let Some(vm) = &self.vm {
                vm.stop(run_id).await;
                vm.remove_run_dir(run_id);
            }
        })
    }

    fn stop_all<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.stop_all().await;
            }
            if let Some(vm) = &self.vm {
                vm.stop_all().await;
            }
        })
    }

    fn close<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(sb) = &self.sandbox {
                sb.close().await;
            }
            if let Some(vm) = &self.vm {
                vm.close().await;
            }
        })
    }

    fn mode_name(&self) -> &'static str {
        match (self.sandbox.is_some(), self.vm.is_some()) {
            (true, true) => "sandbox+vm",
            (true, false) => "sandbox",
            (false, true) => "vm",
            (false, false) => "off",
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
