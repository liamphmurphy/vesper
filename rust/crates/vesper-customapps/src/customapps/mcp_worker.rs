//! Sandboxed Custom App MCP server worker & capability-gated RPC dispatcher,
//! ported from `server/internal/customapps/mcp_worker.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, SafeHttpError, safe_client};
use vesper_harness::agentdef::Mode;

use crate::customapps::hls_relay::{HlsRelay, HlsRelaySpec, HlsToolCaller};
use crate::customapps::manifest::{
    ApprovalRequiredError, Capabilities, McpToolSpec, Mounts, TOOL_RE, mode_for,
};
use crate::customapps::media::Media;
use crate::customapps::nix::{Nix, NixStartInput, validate_nix_packages_and_command};
use crate::customapps::rpc_broker::{AppRpcError, AppRpcHandler};
use crate::customapps::sqlite::{SqlBatchResult, SqlResult, SqlStatement};
use crate::customapps::vm::{VmAppSpec, VmBackend, VmExecRequest, VmFileWrite};

const MCP_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(120);
const ALLOW_HOST_MCP_WORKER_ENV: &str = "VESPER_ALLOW_HOST_MCP_WORKER";

pub fn host_mcp_worker_allowed(explicit: bool) -> bool {
    explicit
        || std::env::var(ALLOW_HOST_MCP_WORKER_ENV)
            .map(|v| v.trim() == "1")
            .unwrap_or(false)
}

pub type WorkerBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Outbound HTTP request used by `http_fetch` and `secret_fetch`
/// (Go `usersecrets.Request` in `server/internal/usersecrets/send.go`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OutboundHttpRequest {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: String,
}

/// Outbound HTTP response returned to a custom app MCP worker
/// (Go `usersecrets.Response` in `server/internal/usersecrets/send.go`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OutboundHttpResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: String,
}

/// Narrow stand-in seam for unported `server/internal/usersecrets/service.go`
/// (`usersecrets.Service`) and `server/internal/usersecrets/send.go`.
///
/// Handles host-side secret-injected HTTP requests (`secret_fetch`) so secret
/// plaintext never crosses into a Custom App's sandboxed worker or microVM.
pub trait UserSecretsProvider: Send + Sync {
    fn send_with_secret(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        secret_name: String,
        req: OutboundHttpRequest,
    ) -> WorkerBoxFuture<'_, Result<OutboundHttpResponse, AppError>>;
}

pub type GrantCapabilityFn =
    Arc<dyn Fn(String) -> WorkerBoxFuture<'static, Result<(), AppError>> + Send + Sync>;
pub type SqlQueryFn = Arc<
    dyn Fn(String, Vec<Value>) -> WorkerBoxFuture<'static, Result<SqlResult, AppError>>
        + Send
        + Sync,
>;
pub type SqlBatchFn = Arc<
    dyn Fn(Vec<SqlStatement>) -> WorkerBoxFuture<'static, Result<SqlBatchResult, AppError>>
        + Send
        + Sync,
>;
pub type ApiCallFn = Arc<
    dyn Fn(String, String, Value) -> WorkerBoxFuture<'static, Result<Value, AppError>>
        + Send
        + Sync,
>;
pub type PublicFetchFn = Arc<
    dyn Fn(OutboundHttpRequest) -> WorkerBoxFuture<'static, Result<OutboundHttpResponse, AppError>>
        + Send
        + Sync,
>;

/// Supplies host-side dependencies and capability policy for one custom app MCP
/// server invocation (Go `MCPCallContext`).
#[derive(Clone, Default)]
pub struct McpCallContext {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub app_id: Uuid,
    pub slug: String,
    pub app_name: String,
    pub capabilities: Capabilities,
    pub mounts: Mounts,
    pub app_files: HashMap<String, String>,
    pub manifest_nix_packages: Vec<String>,
    pub bundle_js: String,
    pub interactive: bool,
    pub approved: bool,
    pub always_allow: bool,
    pub on_grant_capability: Option<GrantCapabilityFn>,
    pub secrets: Option<Arc<dyn UserSecretsProvider>>,
    pub sql_query: Option<SqlQueryFn>,
    pub sql_batch: Option<SqlBatchFn>,
    pub api_call: Option<ApiCallFn>,
    pub public_fetch: Option<PublicFetchFn>,
    pub node_binary: String,
    pub media: Option<Media>,
    pub hls_relay: Option<HlsRelay>,
    pub relay_tool_caller: Option<HlsToolCaller>,
    pub nix: Option<Nix>,
    pub vm: Option<Arc<dyn VmBackend>>,
    pub allow_host_fallback: bool,
}

impl std::fmt::Debug for McpCallContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpCallContext")
            .field("slug", &self.slug)
            .field("app_id", &self.app_id)
            .finish_non_exhaustive()
    }
}

pub fn vm_spec_for_app(
    app_id: Uuid,
    slug: &str,
    mounts: &Mounts,
    caps: &Capabilities,
) -> VmAppSpec {
    VmAppSpec {
        app_id,
        slug: slug.to_string(),
        mounts: mounts.clone(),
        allow_public: mode_for(caps, "app.http:outbound") == Mode::Allowed,
        allow_cache_upstream: false,
    }
}

#[derive(Debug, Serialize)]
struct WorkerInitMsg {
    #[serde(rename = "type")]
    kind: &'static str,
    op: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    tool: String,
    #[serde(skip_serializing_if = "Map::is_empty")]
    arguments: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct WorkerOutMsg {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: i64,
    #[serde(default)]
    method: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: String,
    #[serde(default)]
    approval_required: Option<ApprovalRequiredError>,
}

#[derive(Debug, Serialize)]
struct WorkerRpcResult {
    #[serde(rename = "type")]
    kind: &'static str,
    id: i64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval_required: Option<ApprovalRequiredError>,
}

/// Options for [`extract_mcp_tools_with_options`].
#[derive(Clone, Default)]
pub struct ExtractMcpToolsOptions {
    pub node_binary: String,
    pub vm: Option<Arc<dyn VmBackend>>,
    pub slug: String,
    pub allow_host_fallback: bool,
}

/// Validates and extracts a custom app MCP server's tool list.
pub async fn extract_mcp_tools(
    node_binary: &str,
    bundle_js: &str,
) -> Result<Vec<McpToolSpec>, AppError> {
    extract_mcp_tools_with_options(
        &ExtractMcpToolsOptions {
            node_binary: node_binary.to_string(),
            ..Default::default()
        },
        bundle_js,
    )
    .await
}

/// Runs a freshly bundled custom app MCP server with all host RPCs denied to
/// validate and extract its tool list.
pub async fn extract_mcp_tools_with_options(
    opts: &ExtractMcpToolsOptions,
    bundle_js: &str,
) -> Result<Vec<McpToolSpec>, AppError> {
    if bundle_js.trim().is_empty() {
        return Ok(Vec::new());
    }
    let init_msg = WorkerInitMsg {
        kind: "init",
        op: "list_tools",
        tool: String::new(),
        arguments: Map::new(),
    };
    let deny_rpc: AppRpcHandler = Arc::new(|_method, _params| {
        Box::pin(async {
            Err(AppRpcError::Message(
                "host RPC calls are not permitted during tool discovery".to_string(),
            ))
        })
    });

    let raw = if let Some(ref vm) = opts.vm {
        let discovery_id = Uuid::now_v7();
        let slug = if opts.slug.trim().is_empty() {
            "mcp-discovery"
        } else {
            opts.slug.trim()
        };
        let spec = VmAppSpec {
            app_id: discovery_id,
            slug: slug.to_string(),
            mounts: Default::default(),
            allow_public: false,
            allow_cache_upstream: false,
        };
        let res = tokio::time::timeout(
            MCP_DISCOVERY_TIMEOUT,
            run_mcp_worker_in_vm(vm, spec, bundle_js, &init_msg),
        )
        .await;
        let _ = vm.delete_app_vm(discovery_id).await;
        match res {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                return Err(AppError::invalid(
                    "files",
                    format!("MCP server load error: {e}"),
                ));
            }
            Err(_) => {
                return Err(AppError::invalid(
                    "files",
                    "MCP server load error: discovery timed out",
                ));
            }
        }
    } else if host_mcp_worker_allowed(opts.allow_host_fallback) {
        let res = tokio::time::timeout(
            MCP_DISCOVERY_TIMEOUT,
            run_mcp_worker_host(&opts.node_binary, bundle_js, &init_msg, deny_rpc),
        )
        .await;
        match res {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                return Err(AppError::invalid(
                    "files",
                    format!("MCP server load error: {e}"),
                ));
            }
            Err(_) => {
                return Err(AppError::invalid(
                    "files",
                    "MCP server load error: discovery timed out",
                ));
            }
        }
    } else {
        return Err(AppError::conflict(
            "custom app MCP tool discovery requires an isolated microVM backend",
        ));
    };

    #[derive(Deserialize)]
    struct ToolList {
        tools: Vec<McpToolSpec>,
    }
    let mut parsed: ToolList = serde_json::from_value(raw)
        .map_err(|e| AppError::invalid("files", format!("invalid MCP tool manifest: {e}")))?;
    if parsed.tools.is_empty() {
        return Err(AppError::invalid(
            "files",
            "MCP server must export at least one tool",
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(parsed.tools.len());
    for t in &mut parsed.tools {
        t.name = t.name.trim().to_string();
        t.description = t.description.trim().to_string();
        if !TOOL_RE.is_match(&t.name) {
            return Err(AppError::invalid(
                "files",
                format!("invalid MCP tool name {:?}", t.name),
            ));
        }
        if !seen.insert(t.name.clone()) {
            return Err(AppError::invalid(
                "files",
                format!("duplicate MCP tool {:?}", t.name),
            ));
        }
        if t.description.is_empty() {
            return Err(AppError::invalid(
                "files",
                format!("MCP tool {:?} must have a non-empty description", t.name),
            ));
        }
        if t.input_schema.get("type").and_then(Value::as_str) != Some("object") {
            t.input_schema
                .insert("type".to_string(), Value::String("object".to_string()));
        }
        t.input_schema
            .entry("properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    Ok(parsed.tools)
}

/// Checks whether `cap_key` is allowed, requires approval, or is denied for `mc`.
pub async fn check_worker_capability(
    mc: &McpCallContext,
    cap_key: &str,
    summary: &str,
) -> Result<(), AppRpcError> {
    match mode_for(&mc.capabilities, cap_key) {
        Mode::Allowed => Ok(()),
        Mode::Denied | Mode::Invalid(_) => Err(AppRpcError::Message(format!(
            "capability {cap_key:?} is denied for custom app {:?}",
            mc.slug
        ))),
        Mode::RequiresApproval => {
            if mc.approved {
                if mc.always_allow
                    && let Some(ref grant) = mc.on_grant_capability
                {
                    let _ = grant(cap_key.to_string()).await;
                }
                return Ok(());
            }
            if mc.interactive {
                return Err(AppRpcError::ApprovalRequired(ApprovalRequiredError {
                    capability: cap_key.to_string(),
                    summary: summary.to_string(),
                }));
            }
            Err(AppRpcError::Message(format!(
                "capability {cap_key:?} requires user approval"
            )))
        }
    }
}

/// Dispatches one host RPC call from a custom app MCP worker or Nix process.
pub async fn dispatch_worker_rpc(
    mc: &McpCallContext,
    method: &str,
    params: Value,
) -> Result<Value, AppRpcError> {
    match method {
        "sql" => {
            let query = params
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = params
                .get("params")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ro = crate::customapps::sqlite::classify_sql(&query)
                .map_err(|e| AppRpcError::Message(e.to_string()))?;
            let cap = if ro { "app.sql:read" } else { "app.sql:write" };
            check_worker_capability(mc, cap, &format!("Run SQL on app {}", mc.slug)).await?;
            let Some(ref f) = mc.sql_query else {
                return Err(AppRpcError::Message("app SQL is unavailable".to_string()));
            };
            let res = f(query, args)
                .await
                .map_err(|e| AppRpcError::Message(e.to_string()))?;
            serde_json::to_value(res).map_err(|e| AppRpcError::Message(e.to_string()))
        }
        "sql_batch" => {
            let stmts: Vec<SqlStatement> = params
                .get("statements")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| AppRpcError::Message(e.to_string()))?
                .unwrap_or_default();
            let (all_ro, _) = crate::customapps::sqlite::classify_sql_batch(&stmts)
                .map_err(|e| AppRpcError::Message(e.to_string()))?;
            let cap = if all_ro {
                "app.sql:read"
            } else {
                "app.sql:write"
            };
            check_worker_capability(mc, cap, &format!("Run SQL batch on app {}", mc.slug)).await?;
            let Some(ref f) = mc.sql_batch else {
                return Err(AppRpcError::Message("app SQL is unavailable".to_string()));
            };
            let res = f(stmts)
                .await
                .map_err(|e| AppRpcError::Message(e.to_string()))?;
            serde_json::to_value(res).map_err(|e| AppRpcError::Message(e.to_string()))
        }
        "api" => {
            let http_method = params
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let body = params.get("body").cloned().unwrap_or(Value::Null);
            let cap = if matches!(http_method.as_str(), "GET" | "HEAD") {
                "vesper.api:read"
            } else {
                "vesper.api:write"
            };
            check_worker_capability(mc, cap, &format!("Call Vesper API {http_method} {path}"))
                .await?;
            let Some(ref f) = mc.api_call else {
                return Err(AppRpcError::Message(
                    "Vesper API bridge is unavailable".to_string(),
                ));
            };
            f(http_method, path, body)
                .await
                .map_err(|e| AppRpcError::Message(e.to_string()))
        }
        "http_fetch" => {
            let req: OutboundHttpRequest =
                serde_json::from_value(params).map_err(|e| AppRpcError::Message(e.to_string()))?;
            check_worker_capability(
                mc,
                "app.http:outbound",
                &format!("Fetch outbound URL {}", req.url),
            )
            .await?;
            let resp = if let Some(ref f) = mc.public_fetch {
                f(req)
                    .await
                    .map_err(|e| AppRpcError::Message(e.to_string()))?
            } else {
                default_public_fetch(req)
                    .await
                    .map_err(|e| AppRpcError::Message(e.to_string()))?
            };
            serde_json::to_value(resp).map_err(|e| AppRpcError::Message(e.to_string()))
        }
        "secret_fetch" => {
            let secret_name = params
                .get("secret")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let req: OutboundHttpRequest =
                serde_json::from_value(params.get("request").cloned().unwrap_or(params.clone()))
                    .map_err(|e| AppRpcError::Message(e.to_string()))?;
            let cap = format!("secret:{secret_name}");
            check_worker_capability(
                mc,
                &cap,
                &format!("Use secret {secret_name} to call {}", req.url),
            )
            .await?;
            let Some(ref provider) = mc.secrets else {
                return Err(AppRpcError::Message(
                    "user secrets provider is unavailable".to_string(),
                ));
            };
            let resp = provider
                .send_with_secret(mc.workspace_id, mc.user_id, secret_name, req)
                .await
                .map_err(|e| AppRpcError::Message(e.to_string()))?;
            serde_json::to_value(resp).map_err(|e| AppRpcError::Message(e.to_string()))
        }
        "media_download" | "media_import" | "media_status" | "media_delete" => {
            let Some(ref media) = mc.media else {
                return Err(AppRpcError::Message(
                    "media downloads are unavailable".to_string(),
                ));
            };
            match method {
                "media_download" => {
                    let url = params.get("url").and_then(Value::as_str).unwrap_or("");
                    check_worker_capability(
                        mc,
                        "app.media:download",
                        &format!("Download video {} into Vesper", url.trim()),
                    )
                    .await?;
                    let item = media
                        .start(mc.app_id, url)
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    serde_json::to_value(item).map_err(|e| AppRpcError::Message(e.to_string()))
                }
                "media_import" => {
                    let path_str = params.get("path").and_then(Value::as_str).unwrap_or("");
                    let job_id_str = params.get("job_id").and_then(Value::as_str).unwrap_or("");
                    check_worker_capability(
                        mc,
                        "app.media:download",
                        &format!("Import video {} from Nix job into Vesper", path_str.trim()),
                    )
                    .await?;
                    let Some(ref nix) = mc.nix else {
                        return Err(AppRpcError::Message(
                            "nix package runner is unavailable".to_string(),
                        ));
                    };
                    let job_id = Uuid::parse_str(job_id_str.trim())
                        .map_err(|_| AppRpcError::Message("invalid job id".to_string()))?;
                    let (abs_path, clean_rel, _) = nix
                        .resolve_job_file(mc.app_id, job_id, path_str)
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    let item = media
                        .import_file(
                            mc.app_id,
                            &format!("nix-job:{job_id}/{clean_rel}"),
                            &abs_path,
                        )
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    serde_json::to_value(item).map_err(|e| AppRpcError::Message(e.to_string()))
                }
                "media_status" => {
                    let id_str = params.get("id").and_then(Value::as_str).unwrap_or("");
                    let id = Uuid::parse_str(id_str.trim())
                        .map_err(|_| AppRpcError::Message("invalid media id".to_string()))?;
                    let item = media
                        .status(mc.app_id, id)
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    serde_json::to_value(item).map_err(|e| AppRpcError::Message(e.to_string()))
                }
                _ => {
                    let id_str = params.get("id").and_then(Value::as_str).unwrap_or("");
                    let id = Uuid::parse_str(id_str.trim())
                        .map_err(|_| AppRpcError::Message("invalid media id".to_string()))?;
                    media
                        .delete(mc.app_id, id)
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    Ok(json!({ "deleted": id }))
                }
            }
        }
        "hls_start" | "hls_stop" => {
            let Some(ref relay) = mc.hls_relay else {
                return Err(AppRpcError::Message("HLS relay is unavailable".to_string()));
            };
            if method == "hls_start" {
                check_worker_capability(
                    mc,
                    "app.media:relay",
                    &format!("Start local HLS relay for {}", mc.slug),
                )
                .await?;
                let spec: HlsRelaySpec = serde_json::from_value(params)
                    .map_err(|e| AppRpcError::Message(e.to_string()))?;
                let Some(ref caller) = mc.relay_tool_caller else {
                    return Err(AppRpcError::Message(
                        "HLS relay tool caller is unavailable".to_string(),
                    ));
                };
                let stream = relay
                    .start(mc.app_id, spec, Arc::clone(caller))
                    .await
                    .map_err(|e| AppRpcError::Message(e.to_string()))?;
                serde_json::to_value(stream).map_err(|e| AppRpcError::Message(e.to_string()))
            } else {
                let id_str = params.get("id").and_then(Value::as_str).unwrap_or("");
                let id = Uuid::parse_str(id_str.trim())
                    .map_err(|_| AppRpcError::Message("invalid stream id".to_string()))?;
                relay
                    .stop(mc.app_id, id)
                    .map_err(|e| AppRpcError::Message(e.to_string()))?;
                Ok(json!({ "stopped": id }))
            }
        }
        "nix_start" | "nix_run" | "nix_status" | "nix_cancel" | "nix_delete" | "nix_read_file" => {
            let Some(ref nix) = mc.nix else {
                return Err(AppRpcError::Message(
                    "nix package runner is unavailable".to_string(),
                ));
            };
            match method {
                "nix_start" | "nix_run" => {
                    let mut input: NixStartInput = serde_json::from_value(params)
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    let (pkgs, _) =
                        validate_nix_packages_and_command(&input.packages, &input.command)
                            .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    for pkg in &pkgs {
                        check_worker_capability(
                            mc,
                            &format!("nix:{pkg}"),
                            &format!("Run Nix package {pkg} for {}", mc.slug),
                        )
                        .await?;
                    }
                    input.allow_public =
                        mode_for(&mc.capabilities, "app.http:outbound") == Mode::Allowed;
                    input.app_files = mc.app_files.clone();
                    let job = if method == "nix_run" {
                        nix.run(mc.app_id, &mc.slug, &mc.mounts, input).await
                    } else {
                        nix.start(mc.app_id, &mc.slug, &mc.mounts, input).await
                    }
                    .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    serde_json::to_value(job).map_err(|e| AppRpcError::Message(e.to_string()))
                }
                "nix_status" | "nix_cancel" | "nix_delete" => {
                    let id_str = params.get("id").and_then(Value::as_str).unwrap_or("");
                    let id = Uuid::parse_str(id_str.trim())
                        .map_err(|_| AppRpcError::Message("invalid job id".to_string()))?;
                    if method == "nix_delete" {
                        nix.delete(mc.app_id, id)
                            .await
                            .map_err(|e| AppRpcError::Message(e.to_string()))?;
                        Ok(json!({ "deleted": id }))
                    } else if method == "nix_cancel" {
                        let job = nix
                            .cancel(mc.app_id, id)
                            .await
                            .map_err(|e| AppRpcError::Message(e.to_string()))?;
                        serde_json::to_value(job).map_err(|e| AppRpcError::Message(e.to_string()))
                    } else {
                        let job = nix
                            .status(mc.app_id, id)
                            .await
                            .map_err(|e| AppRpcError::Message(e.to_string()))?;
                        serde_json::to_value(job).map_err(|e| AppRpcError::Message(e.to_string()))
                    }
                }
                _ => {
                    let id_str = params.get("id").and_then(Value::as_str).unwrap_or("");
                    let id = Uuid::parse_str(id_str.trim())
                        .map_err(|_| AppRpcError::Message("invalid job id".to_string()))?;
                    let path_str = params.get("path").and_then(Value::as_str).unwrap_or("");
                    let enc = params
                        .get("encoding")
                        .and_then(Value::as_str)
                        .unwrap_or("utf8");
                    let res = nix
                        .read_file(mc.app_id, id, path_str, enc)
                        .await
                        .map_err(|e| AppRpcError::Message(e.to_string()))?;
                    Ok(Value::Object(res))
                }
            }
        }
        other => Err(AppRpcError::Message(format!(
            "unknown RPC method {other:?}"
        ))),
    }
}

/// Executes a named tool inside a sandboxed Node worker (microVM or opt-in host
/// fallback) and services capability-gated host RPCs over stdio.
pub async fn call_mcp_tool(
    mc: McpCallContext,
    tool: &str,
    args: Map<String, Value>,
) -> Result<Value, AppError> {
    if mc.bundle_js.trim().is_empty() {
        return Err(AppError::conflict(format!(
            "custom app {:?} does not define an MCP server",
            mc.slug
        )));
    }
    let init_msg = WorkerInitMsg {
        kind: "init",
        op: "call_tool",
        tool: tool.to_string(),
        arguments: args,
    };

    if let Some(ref vm) = mc.vm {
        let spec = vm_spec_for_app(mc.app_id, &mc.slug, &mc.mounts, &mc.capabilities);
        let res = tokio::time::timeout(
            MCP_CALL_TIMEOUT,
            run_mcp_worker_in_vm(vm, spec, &mc.bundle_js, &init_msg),
        )
        .await;
        return match res {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(AppError::internal(e)),
            Err(_) => Err(AppError::internal("MCP tool call timed out")),
        };
    }

    if !host_mcp_worker_allowed(mc.allow_host_fallback) {
        return Err(AppError::conflict(
            "custom app MCP tool execution requires an isolated microVM backend",
        ));
    }

    let mc_arc = Arc::new(mc);
    let mc_for_rpc = Arc::clone(&mc_arc);
    let rpc_handler: AppRpcHandler = Arc::new(move |method, params| {
        let ctx = Arc::clone(&mc_for_rpc);
        Box::pin(async move { dispatch_worker_rpc(&ctx, &method, params).await })
    });

    match tokio::time::timeout(
        MCP_CALL_TIMEOUT,
        run_mcp_worker_host(
            &mc_arc.node_binary,
            &mc_arc.bundle_js,
            &init_msg,
            rpc_handler,
        ),
    )
    .await
    {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(AppError::internal(e)),
        Err(_) => Err(AppError::internal("MCP tool call timed out")),
    }
}

async fn default_public_fetch(req: OutboundHttpRequest) -> Result<OutboundHttpResponse, AppError> {
    let u =
        Url::parse(req.url.trim()).map_err(|_| AppError::invalid("url", "invalid outbound URL"))?;
    if u.scheme() != "https" && u.scheme() != "http" {
        return Err(AppError::invalid("url", "only http/https URLs are allowed"));
    }
    let method = reqwest::Method::from_bytes(
        if req.method.trim().is_empty() {
            "GET"
        } else {
            req.method.trim()
        }
        .as_bytes(),
    )
    .map_err(|_| AppError::invalid("method", "invalid HTTP method"))?;

    let client = safe_client(SafeClientOptions::default()).map_err(AppError::internal)?;
    let mut http_req = reqwest::Request::new(method, u);
    for (k, v) in &req.headers {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            http_req.headers_mut().insert(name, val);
        }
    }
    if !req.body.is_empty() {
        *http_req.body_mut() = Some(reqwest::Body::from(req.body));
    }
    let resp = client.execute(http_req).await.map_err(|e| match e {
        SafeHttpError::Blocked(b) => AppError::invalid("url", b.reason),
        other => AppError::internal(other),
    })?;
    let status = resp.status().as_u16();
    let mut headers = HashMap::new();
    for (k, v) in resp.headers() {
        if let Ok(s) = v.to_str() {
            headers.insert(k.to_string(), s.to_string());
        }
    }
    let body = resp.text().await.map_err(AppError::internal)?;
    Ok(OutboundHttpResponse {
        status,
        headers,
        body,
    })
}

async fn run_mcp_worker_in_vm(
    vm: &Arc<dyn VmBackend>,
    spec: VmAppSpec,
    bundle_js: &str,
    init_msg: &WorkerInitMsg,
) -> Result<Value, String> {
    let guest_bundle = "/tmp/vesper-mcp-bundle.cjs";
    let mut env = HashMap::new();
    env.insert("NODE_NO_WARNINGS".to_string(), "1".to_string());
    let proc = vm
        .start_app_vm_process(VmExecRequest {
            app: spec,
            argv: vec!["node".to_string(), guest_bundle.to_string()],
            env,
            dir: "/workspace".to_string(),
            files: vec![VmFileWrite {
                path: guest_bundle.to_string(),
                data: bundle_js.as_bytes().to_vec(),
                mode: 0o600,
            }],
        })
        .await?;

    let mut line = serde_json::to_vec(init_msg).map_err(|e| e.to_string())?;
    line.push(b'\n');
    let _ = proc.write_stdin(line).await;
    let _ = proc.close_stdin().await;
    let code = proc.wait().await?;
    let stdout = proc.read_stdout().await.unwrap_or_default();
    let stderr = proc.read_stderr().await.unwrap_or_default();
    let _ = proc.close().await;

    for raw_line in String::from_utf8_lossy(&stdout).lines() {
        if let Ok(msg) = serde_json::from_str::<WorkerOutMsg>(raw_line)
            && msg.kind == "result"
        {
            if msg.ok {
                return Ok(msg.result);
            }
            return Err(msg.error);
        }
    }
    Err(format!(
        "MCP worker exited with code {code}: {}",
        String::from_utf8_lossy(&stderr).trim()
    ))
}

async fn run_mcp_worker_host(
    node_binary: &str,
    bundle_js: &str,
    init_msg: &WorkerInitMsg,
    rpc_handler: AppRpcHandler,
) -> Result<Value, String> {
    let node = if node_binary.trim().is_empty() {
        "node"
    } else {
        node_binary.trim()
    };
    let tmp = std::env::temp_dir().join(format!("vesper-mcp-{}.cjs", Uuid::now_v7()));
    std::fs::write(&tmp, bundle_js).map_err(|e| e.to_string())?;

    let mut child = tokio::process::Command::new(node)
        .arg(&tmp)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("NODE_NO_WARNINGS", "1")
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("spawn node worker: {e}")
        })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "missing worker stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing worker stdout".to_string())?;

    let mut init_line = serde_json::to_vec(init_msg).map_err(|e| e.to_string())?;
    init_line.push(b'\n');
    stdin
        .write_all(&init_line)
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let result = loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break Err("MCP worker exited without returning a result".to_string());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<WorkerOutMsg>(trimmed) else {
            continue;
        };
        match msg.kind.as_str() {
            "rpc" => {
                let resp = match rpc_handler(msg.method, msg.params).await {
                    Ok(val) => WorkerRpcResult {
                        kind: "rpc_result",
                        id: msg.id,
                        ok: true,
                        result: Some(val),
                        error: String::new(),
                        approval_required: None,
                    },
                    Err(AppRpcError::ApprovalRequired(ar)) => WorkerRpcResult {
                        kind: "rpc_result",
                        id: msg.id,
                        ok: false,
                        result: None,
                        error: ar.to_string(),
                        approval_required: Some(ar),
                    },
                    Err(AppRpcError::Message(err_msg)) => WorkerRpcResult {
                        kind: "rpc_result",
                        id: msg.id,
                        ok: false,
                        result: None,
                        error: err_msg,
                        approval_required: None,
                    },
                };
                let mut out_bytes = serde_json::to_vec(&resp).map_err(|e| e.to_string())?;
                out_bytes.push(b'\n');
                let _ = stdin.write_all(&out_bytes).await;
                let _ = stdin.flush().await;
            }
            "result" => {
                if msg.ok {
                    break Ok(msg.result);
                }
                if let Some(ar) = msg.approval_required {
                    break Err(ar.to_string());
                }
                break Err(msg.error);
            }
            _ => {}
        }
    };

    drop(stdin);
    let _ = child.wait().await;
    let _ = std::fs::remove_file(&tmp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capability_enforcement_allows_denies_and_requires_approval() {
        let mut caps = Capabilities::new();
        caps.insert("app.http:outbound".to_string(), Mode::RequiresApproval);
        caps.insert("vesper.api:write".to_string(), Mode::Denied);

        let mc = McpCallContext {
            slug: "demo".to_string(),
            capabilities: caps,
            interactive: true,
            approved: false,
            ..Default::default()
        };

        assert!(
            check_worker_capability(&mc, "app.sql:read", "sql")
                .await
                .is_ok()
        );
        assert!(matches!(
            check_worker_capability(&mc, "app.http:outbound", "fetch").await,
            Err(AppRpcError::ApprovalRequired(_))
        ));
        assert!(matches!(
            check_worker_capability(&mc, "vesper.api:write", "write").await,
            Err(AppRpcError::Message(_))
        ));
    }

    #[tokio::test]
    async fn extract_mcp_tools_fails_closed_without_vm() {
        let err =
            extract_mcp_tools_with_options(&ExtractMcpToolsOptions::default(), "console.log('hi')")
                .await
                .unwrap_err();
        assert!(matches!(err, AppError::Conflict { .. }));
    }
}
