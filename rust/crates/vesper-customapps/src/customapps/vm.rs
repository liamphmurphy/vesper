//! Custom App microVM backend trait and telemetry types, ported from
//! `server/internal/customapps/vm.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::customapps::manifest::Mounts;
use crate::customapps::rpc_broker::AppRpcBroker;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Runtime state of a Custom App's microVM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmState {
    #[default]
    Stopped,
    Running,
    Paused,
}

/// Current state and basic telemetry of a Custom App VM.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmStatus {
    pub available: bool,
    pub state: VmState,
    pub active_calls: i32,
    pub mount_count: i32,
    pub allow_public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booted_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<DateTime<Utc>>,
}

/// Isolation policy and host mounts for a Custom App VM.
#[derive(Debug, Clone, Default)]
pub struct VmAppSpec {
    pub app_id: Uuid,
    pub slug: String,
    pub mounts: Mounts,
    pub allow_public: bool,
    pub allow_cache_upstream: bool,
}

/// File written inside a Custom App's microVM before exec.
#[derive(Debug, Clone)]
pub struct VmFileWrite {
    pub path: String,
    pub data: Vec<u8>,
    pub mode: u32,
}

/// Request to start a process inside a Custom App's microVM.
#[derive(Debug, Clone, Default)]
pub struct VmExecRequest {
    pub app: VmAppSpec,
    pub argv: Vec<String>,
    pub env: HashMap<String, String>,
    pub dir: String,
    pub files: Vec<VmFileWrite>,
}

/// Output captured from a finished VM process.
#[derive(Debug, Clone, Default)]
pub struct VmProcessOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Running process inside a Custom App's microVM.
pub trait VmProcess: Send + Sync {
    fn write_stdin(&self, data: Vec<u8>) -> BoxFuture<'_, Result<(), String>>;
    fn close_stdin(&self) -> BoxFuture<'_, Result<(), String>>;
    fn read_stdout(&self) -> BoxFuture<'_, Result<Vec<u8>, String>>;
    fn read_stderr(&self) -> BoxFuture<'_, Result<Vec<u8>, String>>;
    fn kill(&self, grace: Duration) -> BoxFuture<'_, Result<(), String>>;
    fn wait(&self) -> BoxFuture<'_, Result<i32, String>>;
    fn close(&self) -> BoxFuture<'_, Result<(), String>>;
}

/// Runs Custom App workloads (Nix jobs and server.ts MCP workers) inside
/// per-app isolated Linux microVMs.
pub trait VmBackend: Send + Sync {
    fn start_app_vm_process(
        &self,
        req: VmExecRequest,
    ) -> BoxFuture<'_, Result<Arc<dyn VmProcess>, String>>;

    fn read_app_vm_file(
        &self,
        app: VmAppSpec,
        guest_path: String,
        limit: i64,
    ) -> BoxFuture<'_, Result<Vec<u8>, String>>;

    fn unlink_app_vm_paths(
        &self,
        app: VmAppSpec,
        paths: Vec<String>,
        recursive: bool,
    ) -> BoxFuture<'_, Result<(), String>>;

    fn sync_app_vm_policy(&self, app: VmAppSpec) -> BoxFuture<'_, Result<(), String>>;

    fn app_vm_status(&self, app_id: Uuid) -> VmStatus;

    fn stop_app_vm(&self, app_id: Uuid) -> BoxFuture<'_, Result<(), String>>;

    fn restart_app_vm(&self, app: VmAppSpec) -> BoxFuture<'_, Result<(), String>>;

    fn delete_app_vm(&self, app_id: Uuid) -> BoxFuture<'_, Result<(), String>>;

    fn notify_app_window_closed(&self, app_id: Uuid);

    fn set_app_rpc_handler(&self, broker: Arc<AppRpcBroker>);
}
