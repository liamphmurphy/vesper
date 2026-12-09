//! Layer 3 Agent API (`server/internal/agentapi`): Streamable HTTP MCP
//! (`/mcp`) and REST Agent API (`/api/v1/agent/*`), tool profiles, Code Mode,
//! and Phase 0/1 persona tools.
//!
//! Phase 3a implements the transport, auth/profile gating, Code Mode, and the
//! Phase 0/1 tool modules whose backing services are already ported in
//! `vesper-runner`. Phase 3b domain crates (`vesper-knowledge`, `vesper-comms`,
//! `vesper-customapps`, `vesper-dev`) plug their tools in through
//! [`ToolRegistry::register_domain`] and [`Deps::with_extension`] without
//! modifying this crate's core.

pub mod error;
pub mod proxy;
pub mod tools;
pub mod transport;

use std::any::{Any, TypeId};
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
use vesper_runner::localmodel::Service as LocalModelService;
use vesper_runner::runs::Service as RunsService;

use crate::error::McpError;
pub use crate::proxy::{ConnectorCallExtension, ConnectorCallProvider};
pub use crate::tools::parity::{
    CodeGraphBlastRadiusRequest, CodeGraphMcpExtension, CodeGraphMcpProvider,
    CodeGraphPackageDepsRequest,
};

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
/// Mirrors Go's `agentapi.Deps`, with an `extensions` type-map so Phase 3b
/// domain services can be attached cleanly without altering this struct.
#[derive(Clone)]
pub struct Deps {
    pub pool: PgPool,
    pub runs: Arc<RunsService>,
    pub hub: Hub,
    pub blobs: Option<Arc<blob::Store>>,
    pub local_models: Option<Arc<LocalModelService>>,
    pub sandbox_bin: Option<String>,
    pub web_search_endpoint: Option<String>,
    pub version: Arc<str>,
    pub registry: Arc<ToolRegistry>,
    extensions: Arc<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl Deps {
    pub fn new(pool: PgPool, runs: Arc<RunsService>, hub: Hub) -> Self {
        Self {
            pool,
            runs,
            hub,
            blobs: None,
            local_models: None,
            sandbox_bin: None,
            web_search_endpoint: None,
            version: Arc::from("0.1.0"),
            registry: Arc::new(ToolRegistry::default_phase3a()),
            extensions: Arc::new(HashMap::new()),
        }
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
    pub fn with_codegraph_provider(self, provider: Arc<dyn CodeGraphMcpProvider>) -> Self {
        self.with_extension(Arc::new(CodeGraphMcpExtension(provider)))
    }

    /// Attaches a custom upstream MCP connector caller (e.g. with OAuth token
    /// refresh) for `/mcp/connectors/{slug}`.
    #[must_use]
    pub fn with_connector_caller(self, provider: Arc<dyn ConnectorCallProvider>) -> Self {
        self.with_extension(Arc::new(ConnectorCallExtension(provider)))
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

    /// Attaches an opaque Phase 3b domain service retrievable via [`Deps::extension`].
    #[must_use]
    pub fn with_extension<T: Send + Sync + 'static>(mut self, svc: Arc<T>) -> Self {
        let mut map = (*self.extensions).clone();
        map.insert(TypeId::of::<T>(), svc);
        self.extensions = Arc::new(map);
        self
    }

    /// Retrieves a Phase 3b domain service previously registered with [`Deps::with_extension`].
    pub fn extension<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.extensions
            .get(&TypeId::of::<T>())
            .and_then(|v| Arc::clone(v).downcast::<T>().ok())
    }
}

/// Mounts `/mcp` (Streamable HTTP JSON-RPC 2.0) and `/api/v1/agent/*` (REST
/// Agent API) onto a single axum [`Router`].
pub fn router(deps: Deps) -> Router {
    transport::router(deps)
}
