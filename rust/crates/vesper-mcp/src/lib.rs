//! Layer 3 Agent API: Streamable HTTP MCP
//! (`/mcp`) and REST Agent API (`/api/v1/agent/*`), tool profiles, Code Mode,
//! and Phase 0/1 persona tools.
//!
//! Phase 3a implements the transport, auth/profile gating, Code Mode, and the
//! Phase 0/1 tool modules whose backing services are already ported in
//! `vesper-runner`. Domain services are wired at compile time via
//! [`ApplicationServices`] on [`Deps`].

pub mod error;
pub mod eval_executor;
pub mod proxy;
pub mod services;
pub mod tools;
pub mod transport;
pub mod warroom_stores;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::Router;
use serde_json::Value;
use sqlx::PgPool;
use vesper_core::blob;
use vesper_realtime::hub::Hub;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::engine::desktop_vm::DesktopVmBackend;
use vesper_runner::localmodel::Service as LocalModelService;
use vesper_runner::runs::Service as RunsService;

use crate::error::McpError;
pub use crate::eval_executor::ChatTurnCaseExecutor;
pub use crate::proxy::{ConnectorCallExtension, ConnectorCallProvider};
pub use crate::services::{ApplicationServices, ApplicationServicesConfig};
use crate::tools::dev_tools::DevToolsTiming;
use crate::tools::dev_workbench::BrowserCoPilotTiming;
pub use crate::tools::parity::{
    CodeGraphBlastRadiusRequest, CodeGraphMcpExtension, CodeGraphMcpProvider,
    CodeGraphPackageDepsRequest,
};

/// Shared dynamic handle to the local microVM runner's Desktop VM backend.
pub type SharedDesktopVmSlot = Arc<tokio::sync::RwLock<Option<Arc<dyn DesktopVmBackend>>>>;

/// Async workspace file reader hook for MCP `source_path` uploads.
/// In production [`ToolContext::read_workspace_file`] dispatches
/// `NodeJobKind::ReadWorkspaceFile` over Node Link to the node holding the
/// active turn's run; tests can inject a stub via [`Deps::with_workspace_file_reader`].
pub trait WorkspaceFileReader: Send + Sync {
    fn read_file(
        &self,
        run_id: uuid::Uuid,
        path: String,
        max_bytes: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, McpError>> + Send>>;
}

/// Async tool handler signature invoked by both MCP `tools/call` and REST
/// `POST /api/v1/agent/tools/{name}`.
pub type ToolHandler = Arc<
    dyn Fn(ToolContext, Value) -> Pin<Box<dyn Future<Output = Result<Value, McpError>> + Send>>
        + Send
        + Sync,
>;

/// Per-invocation context passed to every registered tool handler.
#[derive(Clone)]
pub struct ToolContext {
    pub deps: Deps,
    pub caller: Caller,
    pub tool_name: String,
}

impl ToolContext {
    /// Reads a workspace-relative file from the active turn's workspace,
    /// enforcing path confinement and `max_bytes`. Returns `(normalized_path, bytes)`.
    pub async fn read_workspace_file(
        &self,
        raw_path: &str,
        max_bytes: usize,
    ) -> Result<(String, Vec<u8>), McpError> {
        use std::time::Duration;

        use base64::Engine as _;
        use serde_json::json;
        use vesper_proto::runner_node::{
            MAX_WORKSPACE_FILE_READ_BYTES, NodeJobKind, NodeJobRequest,
            validate_workspace_read_path,
        };

        let clean = validate_workspace_read_path(raw_path)
            .map_err(|msg| McpError::invalid(format!("source_path: {msg}")))?;
        let limit = max_bytes.min(MAX_WORKSPACE_FILE_READ_BYTES);
        let run_id = self
            .caller
            .run_id
            .ok_or_else(|| McpError::conflict("source_path requires an active turn workspace"))?;

        let bytes = if let Some(reader) = &self.deps.workspace_file_reader {
            reader.read_file(run_id, clean.clone(), limit).await?
        } else {
            let jobs = self.deps.node_jobs.as_ref().ok_or_else(|| {
                McpError::conflict("reading workspace files isn't available here")
            })?;
            let req = NodeJobRequest {
                job_id: uuid::Uuid::now_v7().to_string(),
                workspace_id: self.caller.agent.workspace_id.to_string(),
                kind: NodeJobKind::ReadWorkspaceFile,
                payload: json!({
                    "run_id": run_id.to_string(),
                    "path": clean,
                    "max_bytes": limit,
                }),
                secrets: Default::default(),
            };
            let result = jobs
                .dispatch_for_run(&run_id.to_string(), req, Duration::from_secs(30))
                .await
                .map_err(|err| {
                    McpError::conflict(format!("failed to read workspace file '{clean}': {err}"))
                })?;
            if !result.ok || result.kind != NodeJobKind::ReadWorkspaceFile {
                let reason = result
                    .error
                    .unwrap_or_else(|| "node refused workspace file read".to_owned());
                return Err(McpError::invalid(format!("source_path: {reason}")));
            }
            let encoded = result.output["data_base64"].as_str().ok_or_else(|| {
                McpError::internal("workspace file reader returned missing data_base64")
            })?;
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|err| {
                    McpError::internal(format!("workspace file reader returned bad base64: {err}"))
                })?
        };
        if bytes.len() > limit {
            return Err(McpError::invalid(format!(
                "source_path: file exceeds the {limit} byte limit"
            )));
        }
        Ok((clean, bytes))
    }

    /// Reads a UTF-8 text file from the active turn's workspace.
    pub async fn read_workspace_text(
        &self,
        raw_path: &str,
        max_bytes: usize,
    ) -> Result<(String, String), McpError> {
        let (clean, bytes) = self.read_workspace_file(raw_path, max_bytes).await?;
        let text = String::from_utf8(bytes)
            .map_err(|_| McpError::invalid("source_path: file is not valid UTF-8"))?;
        Ok((clean, text))
    }
}

/// Metadata and handler for a single Agent API / MCP tool.
#[derive(Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub handler: ToolHandler,
}

impl ToolDef {
    /// Builds a [`ToolDef`] from an async closure.
    pub fn new<F, Fut>(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        read_only: bool,
        f: F,
    ) -> Self
    where
        F: Fn(ToolContext, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, McpError>> + Send + 'static,
    {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            read_only,
            handler: Arc::new(move |ctx, args| Box::pin(f(ctx, args))),
        }
    }
}

/// Pluggable registry of MCP + REST Agent API tools.
///
/// Phase 3a populates all Phase 0/1 tools via [`ToolRegistry::default_phase3a`].
/// Phase 3b domain crates add their tools via [`ToolRegistry::register_domain`].
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: Vec<ToolDef>,
    by_name: HashMap<String, usize>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a registry containing all Phase 3a tools.
    pub fn default_phase3a() -> Self {
        let mut reg = Self::new();
        tools::register_all(&mut reg);
        reg
    }

    /// Registers one tool, replacing any previous tool with the same name.
    pub fn register(&mut self, tool: ToolDef) {
        if let Some(&idx) = self.by_name.get(&tool.name) {
            self.tools[idx] = tool;
        } else {
            let idx = self.tools.len();
            self.by_name.insert(tool.name.clone(), idx);
            self.tools.push(tool);
        }
    }

    /// Registers a batch of tools from a Phase 3b domain crate.
    pub fn register_domain(&mut self, tools: impl IntoIterator<Item = ToolDef>) {
        for tool in tools {
            self.register(tool);
        }
    }

    pub fn get(&self, name: &str) -> Option<&ToolDef> {
        self.by_name.get(name).and_then(|&i| self.tools.get(i))
    }

    pub fn all(&self) -> &[ToolDef] {
        &self.tools
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// Shared dependencies injected into MCP and Agent REST handlers.
///
/// Holds compile-time [`ApplicationServices`]
/// shared with `vesper-http`'s `AppState`.
#[derive(Clone)]
pub struct Deps {
    pub pool: PgPool,
    pub runs: Arc<RunsService>,
    pub hub: Hub,
    pub blobs: Option<Arc<blob::Store>>,
    pub node_jobs: Option<Arc<vesper_realtime::node_jobs::NodeJobDispatcher>>,
    pub local_models: Option<Arc<LocalModelService>>,
    pub sandbox_bin: Option<String>,
    pub web_search_endpoint: Option<String>,
    pub version: Arc<str>,
    pub registry: Arc<ToolRegistry>,
    pub services: Arc<ApplicationServices>,
    pub codegraph_provider: Option<Arc<dyn CodeGraphMcpProvider>>,
    pub connector_caller: Option<Arc<dyn ConnectorCallProvider>>,
    pub desktop_vm: Option<SharedDesktopVmSlot>,
    pub workspace_file_reader: Option<Arc<dyn WorkspaceFileReader>>,
    pub dev_tools_timing: DevToolsTiming,
    pub browser_copilot_timing: BrowserCoPilotTiming,
}

impl Deps {
    pub fn new(pool: PgPool, runs: Arc<RunsService>, hub: Hub) -> Self {
        let services = Arc::new(ApplicationServices::new(ApplicationServicesConfig::new(
            pool.clone(),
        )));
        Self::new_with_services(pool, runs, hub, services)
    }

    /// Creates [`Deps`] sharing a pre-constructed [`ApplicationServices`]
    /// container (e.g. from `vesper-http`'s `AppState`).
    pub fn new_with_services(
        pool: PgPool,
        runs: Arc<RunsService>,
        hub: Hub,
        services: Arc<ApplicationServices>,
    ) -> Self {
        let services = ensure_eval_executor(services, &pool, &runs, &hub);
        Self {
            pool,
            runs,
            hub,
            blobs: None,
            node_jobs: None,
            local_models: None,
            sandbox_bin: None,
            web_search_endpoint: None,
            version: Arc::from("0.1.0"),
            registry: Arc::new(ToolRegistry::default_phase3a()),
            services,
            codegraph_provider: None,
            connector_caller: None,
            desktop_vm: None,
            workspace_file_reader: None,
            dev_tools_timing: DevToolsTiming::default(),
            browser_copilot_timing: BrowserCoPilotTiming::default(),
        }
    }

    #[must_use]
    pub fn with_workspace_file_reader(mut self, reader: Arc<dyn WorkspaceFileReader>) -> Self {
        self.workspace_file_reader = Some(reader);
        self
    }

    #[must_use]
    pub fn with_blobs(mut self, blobs: Arc<blob::Store>) -> Self {
        self.blobs = Some(blobs);
        self
    }

    #[must_use]
    pub fn with_local_models(mut self, svc: Arc<LocalModelService>) -> Self {
        self.local_models = Some(svc);
        self
    }

    #[must_use]
    pub fn with_sandbox_bin(mut self, bin: impl Into<String>) -> Self {
        self.sandbox_bin = Some(bin.into());
        self
    }

    #[must_use]
    pub fn with_web_search_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.web_search_endpoint = Some(endpoint.into());
        self
    }

    /// Attaches a live CodeGraph Explorer provider for `codegraph_blast_radius`
    /// and `codegraph_package_deps`.
    #[must_use]
    pub fn with_codegraph_provider(mut self, provider: Arc<dyn CodeGraphMcpProvider>) -> Self {
        self.codegraph_provider = Some(provider);
        self
    }

    /// Attaches a custom upstream MCP connector caller (e.g. with OAuth token
    /// refresh) for `/mcp/connectors/{slug}`.
    #[must_use]
    pub fn with_connector_caller(mut self, provider: Arc<dyn ConnectorCallProvider>) -> Self {
        self.connector_caller = Some(provider);
        self
    }

    #[must_use]
    pub fn with_version(mut self, version: impl Into<Arc<str>>) -> Self {
        self.version = version.into();
        self
    }

    #[must_use]
    pub fn with_registry(mut self, registry: ToolRegistry) -> Self {
        self.registry = Arc::new(registry);
        self
    }

    #[must_use]
    pub fn with_services(mut self, services: Arc<ApplicationServices>) -> Self {
        self.services = ensure_eval_executor(services, &self.pool, &self.runs, &self.hub);
        self
    }

    #[must_use]
    pub fn with_dev_tools_timing(mut self, timing: DevToolsTiming) -> Self {
        self.dev_tools_timing = timing;
        self
    }

    #[must_use]
    pub fn with_browser_copilot_timing(mut self, timing: BrowserCoPilotTiming) -> Self {
        self.browser_copilot_timing = timing;
        self
    }

    #[must_use]
    pub fn with_desktop_vm(mut self, desktop_vm: SharedDesktopVmSlot) -> Self {
        self.desktop_vm = Some(desktop_vm);
        self
    }
}

/// Ensures `services.evals` has the real chat-turn executor attached unless a
/// caller (e.g. a test) already installed a custom [`vesper_dev::evals::CaseExecutor`].
pub fn ensure_eval_executor(
    services: Arc<ApplicationServices>,
    pool: &PgPool,
    runs: &Arc<RunsService>,
    hub: &Hub,
) -> Arc<ApplicationServices> {
    if services.evals.executor.is_some() {
        return services;
    }
    let mut next = (*services).clone();
    let mut evals = (*next.evals).clone();
    evals.executor = Some(Arc::new(ChatTurnCaseExecutor::new(
        pool.clone(),
        Arc::clone(runs),
        Some(hub.clone()),
    )));
    next.evals = Arc::new(evals);
    Arc::new(next)
}

/// Mounts `/mcp` (Streamable HTTP JSON-RPC 2.0) and `/api/v1/agent/*` (REST
/// Agent API) onto a single axum [`Router`].
pub fn router(deps: Deps) -> Router {
    transport::router(deps)
}
